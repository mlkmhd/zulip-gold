use std::fs::File;
use std::io::{BufRead, Write};
use std::path::Path;

use _zulip_backend::local_image_resize::{self, EmojiStill};
use serde::Deserialize;

use super::{Result, local_files, s3, table_export, write_copy_line};

const UNRESTORED_EMOJI: &str = include_str!("../../../sql/select_unrestored_legacy_emoji.sql");
const RECREATE_REQUIRED: &str = "EXISTS (
    SELECT FROM zulip.django_migrations WHERE app = 'zerver'
    AND (substring(name FROM '^[0-9]{4}') BETWEEN '0553' AND '0769' OR name = '0001_squashed_0569')
) AND NOT EXISTS (
    SELECT FROM zulip.django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0770' AND '0822'
)";

#[derive(Deserialize)]
struct LegacyEmoji {
    id: i64,
    realm_id: i32,
    file_name: String,
    is_animated: bool,
}

pub(super) enum Location<'a> {
    Local(Option<&'a Path>),
    S3(&'a str),
}

enum Storage {
    Local(File),
    S3(s3::Bucket),
}

impl Storage {
    fn open(location: Location<'_>) -> Result<Self> {
        match location {
            Location::Local(path) => {
                let path =
                    path.ok_or("Pass LOCAL_AVATARS_DIR to upgrade legacy organization emoji")?;
                Ok(Self::Local(local_files::open_root(path)?))
            }
            Location::S3(bucket) => Ok(Self::S3(s3::Bucket::from_environment(bucket)?)),
        }
    }

    fn read(&self, path: &str, try_fallback: bool) -> Result<Option<s3::Object>> {
        match self {
            Self::Local(root) => Ok(local_files::read_optional(root, path)?.map(s3::Object::local)),
            Self::S3(bucket) => bucket.read(path, try_fallback),
        }
    }

    fn write_still(
        &self,
        images: &str,
        name: &str,
        source: &s3::Object,
        data: &[u8],
    ) -> Result<()> {
        match self {
            Self::Local(root) => local_files::replace_still(root, images, name, data),
            Self::S3(bucket) => bucket.write_still(&format!("{images}/still/{name}"), source, data),
        }
    }
}

pub(super) fn prepare(database: &str, location: Location<'_>) -> Result<Vec<u8>> {
    let mut sql = Vec::new();
    writeln!(
        sql,
        r"LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;
          SELECT {RECREATE_REQUIRED} AS recreate_legacy_emoji \gset
          \if :recreate_legacy_emoji
          CREATE TEMP TABLE zulip_legacy_emoji ON COMMIT DROP AS {UNRESTORED_EMOJI};
          DO $upgrade$
          BEGIN
              IF EXISTS (SELECT FROM pg_temp.zulip_legacy_emoji WHERE author_id IS NULL) THEN
                  RAISE EXCEPTION 'Cannot recover an emoji without a human organization owner';
              END IF;
          END
          $upgrade$;
          ALTER TABLE pg_temp.zulip_legacy_emoji ALTER COLUMN file_name SET NOT NULL;
          INSERT INTO zulip.zerver_realmemoji (id, realm_id, name, file_name, is_animated, deactivated, author_id)
          SELECT id, realm_id, name, file_name, is_animated, deactivated, author_id FROM pg_temp.zulip_legacy_emoji;
          INSERT INTO zulip.django_migrations (app, name, applied)
          VALUES ('zerver', '0770_recreate_missing_realmemoji', clock_timestamp());
          \endif

          CREATE TEMP TABLE zulip_repaired_emoji (id bigint PRIMARY KEY, file_name text) ON COMMIT DROP;
          COPY pg_temp.zulip_repaired_emoji FROM STDIN;"
    )?;
    // Include pending reconstructions so their still images can be rendered before the upgrade.
    let media = format!(
        r"SELECT {RECREATE_REQUIRED} AS recreate_legacy_emoji,
           EXISTS (
               SELECT FROM zulip.django_migrations
               WHERE app = 'zerver'
               AND (substring(name FROM '^[0-9]{{4}}') BETWEEN '0553' AND '0791' OR name = '0001_squashed_0569')
           ) AND NOT EXISTS (
               SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name IN (
                   '0792_fix_animated_emoji_still_images',
                   '0793_alter_directmessagegroup_huddle_hash_and_more',
                   '0797_userprofile_is_deleted',
                   '0798_remove_userprofile_recipient_and_personal_recipients',
                   '0800_cleanup_case_mismatched_legacy_apns_tokens',
                   '0803_delete_orphan_recipients_and_huddles',
                   '0812_delete_inaccessible_user_topics'
               )
           ) AS repair_emoji \gset
           \if :repair_emoji
           SELECT row_to_json(emoji)
           FROM (SELECT id, realm_id, file_name, is_animated FROM zulip.zerver_realmemoji
                 WHERE file_name IS NOT NULL
                 \if :recreate_legacy_emoji
                 UNION ALL
                 SELECT id, realm_id, file_name, is_animated FROM ({UNRESTORED_EMOJI}) AS recovered
                 WHERE file_name IS NOT NULL
                 \endif
                 ORDER BY id) AS emoji;
           \endif"
    );
    table_export::read_query(database.into(), media.as_bytes(), &[], |reader| {
        let mut rows = reader.lines().peekable();
        if rows.peek().is_none() {
            return Ok(());
        }
        let storage = Storage::open(location)?;
        for row in rows {
            let emoji: LegacyEmoji = serde_json::from_str(&row?)?;
            local_files::check_component(&emoji.file_name)?;
            let images = format!("{}/emoji/images", emoji.realm_id);
            let source = format!("{images}/{}", emoji.file_name);
            let original = storage.read(&format!("{source}.original"), true)?;
            let has_original = original.is_some();
            let data = match original {
                Some(data) => data,
                None => {
                    let Some(data) = storage.read(&source, false)? else {
                        continue;
                    };
                    data
                }
            };
            if !local_image_resize::available() {
                return Err("The legacy emoji upgrade requires libvips 42".into());
            }
            match local_image_resize::emoji_still(&data.bytes, has_original, emoji.is_animated) {
                Some(EmojiStill::Rendered(image)) => {
                    let stem = Path::new(&emoji.file_name)
                        .file_stem()
                        .and_then(|stem| stem.to_str())
                        .ok_or("Expected an emoji file stem")?;
                    storage.write_still(&images, &format!("{stem}.png"), &data, &image)?;
                    if !emoji.is_animated {
                        write_copy_line(&mut sql, &emoji.id.to_string(), &emoji.file_name)?;
                    }
                }
                Some(EmojiStill::Unchanged) => {}
                None => eprintln!("Could not regenerate organization emoji {}", emoji.id),
            }
        }
        Ok(())
    })?;
    writeln!(sql, "\\.")?;
    Ok(sql)
}
