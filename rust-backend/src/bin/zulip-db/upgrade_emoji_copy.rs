use std::io::{BufRead, Read};
use std::path::Path;
use std::{env, fs::File};

use _zulip_backend::local_image_resize::{self, LegacyEmojiFormat};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use super::{
    Result, local_files, realm_media, run_sql, s3, table_export, upgrade_emoji, write_copy_line,
};

// The independent 0576, 0622, and 0639 migrations can appear on older databases.
const COPY_PENDING: &str = "EXISTS (
    SELECT FROM zulip.django_migrations
    WHERE app = 'zerver' AND name = '0552_remove_realm_private_message_policy'
) AND NOT EXISTS (
    SELECT FROM zulip.django_migrations
    WHERE app = 'zerver' AND (
        name = '0001_squashed_0569'
        OR substring(name FROM '^[0-9]{4}') BETWEEN '0553' AND '0575'
        OR substring(name FROM '^[0-9]{4}') BETWEEN '0577' AND '0621'
        OR substring(name FROM '^[0-9]{4}') BETWEEN '0623' AND '0638'
        OR substring(name FROM '^[0-9]{4}') BETWEEN '0640' AND '0822'
    )
)";
const INVALID_EMOJI: &[u8] = include_bytes!("../../../../static/images/bad-emoji.png");
const MAX_IMAGE_BYTES: u64 = 128 * 1024 * 1024;

#[derive(Deserialize, serde::Serialize)]
struct UncopiedEmoji {
    id: i64,
    realm_id: i32,
    author_id: Option<i32>,
    file_name: Option<String>,
}

enum Storage {
    Local(File),
    S3(s3::Bucket),
}

enum Original {
    Local(Vec<u8>),
    S3(Vec<u8>, s3::Download),
}

impl Original {
    fn bytes(&self) -> &[u8] {
        match self {
            Self::Local(bytes) | Self::S3(bytes, _) => bytes,
        }
    }

    fn metadata(&self) -> Option<&s3::Download> {
        match self {
            Self::Local(_) => None,
            Self::S3(_, object) => Some(object),
        }
    }
}

impl Storage {
    fn open(location: &upgrade_emoji::Location<'_>) -> Result<Self> {
        match location {
            upgrade_emoji::Location::Local(path) => {
                let root =
                    path.ok_or("Pass LOCAL_AVATARS_DIR to copy legacy organization emoji")?;
                Ok(Self::Local(local_files::open_root(root)?))
            }
            upgrade_emoji::Location::S3(bucket) => {
                Ok(Self::S3(s3::Bucket::from_environment(bucket)?))
            }
        }
    }

    fn read(&self, object: &str) -> Result<Option<Original>> {
        match self {
            Self::Local(root) => {
                let Some(file) = local_files::open_optional(root, object)? else {
                    return Ok(None);
                };
                let bytes = read_bounded(&file)?;
                Ok(Some(Original::Local(bytes)))
            }
            Self::S3(bucket) => {
                let Some(download) = bucket.download(object, true, None)? else {
                    return Ok(None);
                };
                let bytes = read_bounded(download.file())?;
                Ok(Some(Original::S3(bytes, download)))
            }
        }
    }

    fn write(
        &self,
        emoji: &UncopiedEmoji,
        object: &str,
        bytes: &[u8],
        format: LegacyEmojiFormat,
        original: Option<&Original>,
    ) -> Result<()> {
        match self {
            Self::Local(root) => {
                let (directory, name) = object.rsplit_once('/').expect("generated emoji path");
                local_files::replace_image(root, directory, name, bytes)
            }
            Self::S3(bucket) => bucket.write_migrated_emoji(
                object,
                bytes,
                original.and_then(Original::metadata),
                emoji.realm_id,
                emoji.author_id,
                format.content_type(),
            ),
        }
    }
}

pub(super) fn read_bounded(file: &File) -> Result<Vec<u8>> {
    if file.metadata()?.len() > MAX_IMAGE_BYTES {
        return Ok(Vec::new());
    }
    let mut data = Vec::new();
    file.take(MAX_IMAGE_BYTES + 1).read_to_end(&mut data)?;
    Ok(data)
}

pub(super) fn legacy_salt(location: &upgrade_emoji::Location<'_>) -> Result<String> {
    if let Some(path) = env::var_os("ZULIP_NATIVE_LEGACY_AVATAR_SALT_FILE") {
        return realm_media::read_salt(Path::new(&path));
    }
    if let upgrade_emoji::Location::Local(Some(root)) = location {
        return realm_media::read_salt(&root.join(".avatar-salt"));
    }
    Err("Set ZULIP_NATIVE_LEGACY_AVATAR_SALT_FILE to copy legacy S3 media".into())
}

fn file_name(salt: &str, id: i64, format: LegacyEmojiFormat) -> String {
    let digest = Sha256::digest(format!("{salt}:{id}"));
    let prefix = u32::from_be_bytes(digest[..4].try_into().expect("four digest bytes"));
    let extension = format
        .extension()
        .to_str()
        .expect("fixed ASCII image extension");
    format!("{prefix:08x}{extension}")
}

#[derive(serde::Serialize)]
struct Update {
    #[serde(flatten)]
    old: UncopiedEmoji,
    new_name: Option<String>,
    replace_invalid: bool,
}

fn convert(emoji: UncopiedEmoji, storage: &Storage, salt: &str) -> Result<Update> {
    let images = format!("{}/emoji/images", emoji.realm_id);
    let original = if let Some(name) = emoji.file_name.as_deref() {
        local_files::check_component(name)?;
        match storage.read(&format!("{images}/{name}.original"))? {
            Some(original) => Some(original),
            None => storage.read(&format!("{images}/{name}"))?,
        }
    } else {
        None
    };
    if let Some(original) = original.as_ref()
        && let Some(format) = LegacyEmojiFormat::detect(original.bytes())
    {
        let name = file_name(salt, emoji.id, format);
        if emoji.file_name.as_deref() == Some(&name) {
            return Ok(Update {
                old: emoji,
                new_name: None,
                replace_invalid: false,
            });
        }
        if let Some(rendered) = local_image_resize::render_legacy_emoji(original.bytes(), format) {
            storage.write(
                &emoji,
                &format!("{images}/{name}.original"),
                original.bytes(),
                format,
                Some(original),
            )?;
            storage.write(
                &emoji,
                &format!("{images}/{name}"),
                &rendered.image,
                format,
                Some(original),
            )?;
            if let Some(still) = rendered.still {
                let base_name = name.split_once('.').expect("generated filename").0;
                storage.write(
                    &emoji,
                    &format!("{images}/still/{base_name}.png"),
                    &still,
                    LegacyEmojiFormat::Png,
                    Some(original),
                )?;
            }
            return Ok(Update {
                old: emoji,
                new_name: Some(name),
                replace_invalid: false,
            });
        }
    }
    let format = LegacyEmojiFormat::Png;
    let name = file_name(salt, emoji.id, format);
    storage.write(
        &emoji,
        &format!("{images}/{name}"),
        INVALID_EMOJI,
        format,
        None,
    )?;
    eprintln!(
        "Replaced unreadable legacy emoji {} in organization {}",
        emoji.id, emoji.realm_id
    );
    Ok(Update {
        old: emoji,
        new_name: Some(name),
        replace_invalid: true,
    })
}

pub(super) fn migrate(database: &str, location: &upgrade_emoji::Location<'_>) -> Result<()> {
    let query = format!(
        r"SELECT {COPY_PENDING} AS copy_pending \gset
          \if :copy_pending
          SELECT 'pending';
          SELECT row_to_json(emoji) FROM (
              SELECT id, realm_id, author_id, file_name FROM zulip.zerver_realmemoji ORDER BY id
          ) AS emoji;
          \endif"
    );
    let updates = table_export::read_query(database.into(), query.as_bytes(), &[], |reader| {
        let mut lines = reader.lines();
        let Some(pending) = lines.next().transpose()? else {
            return Ok(None);
        };
        if pending != "pending" {
            return Err("Invalid legacy emoji upgrade result".into());
        }
        let mut lines = lines.peekable();
        let mut updates = Vec::new();
        if lines.peek().is_some() {
            if !local_image_resize::available() {
                return Err("Copying legacy emoji requires libvips 42".into());
            }
            let storage = Storage::open(location)?;
            let salt = legacy_salt(location)?;
            for row in lines {
                let fixed = convert(serde_json::from_str(&row?)?, &storage, &salt)?;
                write_copy_line(&mut updates, "emoji", &serde_json::to_string(&fixed)?)?;
            }
        }
        Ok(Some(updates))
    })?;
    let Some(updates) = updates else {
        return Ok(());
    };
    let start = format!(
        r"LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;
          SELECT {COPY_PENDING} AS copy_pending \gset
          \if :copy_pending
          LOCK TABLE zulip.zerver_realmemoji IN SHARE ROW EXCLUSIVE MODE;
          CREATE TEMP TABLE copied_legacy_emoji (kind text, fields jsonb) ON COMMIT DROP;
          COPY pg_temp.copied_legacy_emoji FROM STDIN;"
    );
    run_sql(database, &[
        start.as_bytes(), b"\n", &updates, br"\.
DO $copy$
BEGIN
    IF EXISTS (
        SELECT FROM pg_temp.copied_legacy_emoji AS copy
        FULL JOIN zulip.zerver_realmemoji AS emoji ON emoji.id = (copy.fields->>'id')::bigint
        WHERE emoji.id IS NULL OR copy.fields IS NULL
            OR emoji.file_name IS DISTINCT FROM copy.fields->>'file_name'
            OR emoji.realm_id IS DISTINCT FROM (copy.fields->>'realm_id')::integer
            OR emoji.author_id IS DISTINCT FROM (copy.fields->>'author_id')::integer
    ) THEN
        RAISE EXCEPTION 'A legacy emoji changed while its media was being copied';
    END IF;
END
$copy$;
UPDATE zulip.zerver_realmemoji AS emoji
SET file_name = copy.fields->>'new_name',
    is_animated = CASE WHEN (copy.fields->>'replace_invalid')::boolean THEN false ELSE emoji.is_animated END,
    deactivated = emoji.deactivated OR (copy.fields->>'replace_invalid')::boolean
FROM pg_temp.copied_legacy_emoji AS copy
WHERE emoji.id = (copy.fields->>'id')::bigint AND copy.fields->>'new_name' IS NOT NULL;
INSERT INTO zulip.django_migrations (app, name, applied)
VALUES ('zerver', '0553_copy_emoji_images', clock_timestamp());
\endif
",
    ])
}
