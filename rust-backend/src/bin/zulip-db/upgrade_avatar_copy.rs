use std::fmt::Write as _;
use std::fs::File;
use std::io::BufRead;

use _zulip_backend::{
    avatar_storage,
    local_image_resize::{self, Shape},
};
use serde::Deserialize;
use sha1_smol::Sha1;

use super::{
    Result, local_files, run_sql, s3, table_export,
    upgrade_emoji::Location,
    upgrade_emoji_copy::{legacy_salt, read_bounded},
    write_copy_line,
};

const COPY_PENDING: &str = "EXISTS (
    SELECT FROM zulip.django_migrations
    WHERE app = 'zerver' AND name = '0543_preregistrationuser_notify_referrer_on_join'
) AND NOT EXISTS (
    SELECT FROM zulip.django_migrations
    WHERE app = 'zerver' AND (
        name = '0001_squashed_0569'
        OR substring(name FROM '^[0-9]{4}') BETWEEN '0544' AND '0575'
        OR substring(name FROM '^[0-9]{4}') BETWEEN '0577' AND '0621'
        OR substring(name FROM '^[0-9]{4}') BETWEEN '0623' AND '0638'
        OR substring(name FROM '^[0-9]{4}') BETWEEN '0640' AND '0822'
    )
)";

#[derive(Deserialize, serde::Serialize)]
struct Avatar {
    id: i32,
    realm_id: i32,
    avatar_version: i16,
}

#[derive(serde::Serialize)]
struct Update {
    #[serde(flatten)]
    avatar: Avatar,
    missing: bool,
}

impl Avatar {
    fn legacy_original(&self, salt: &str) -> String {
        let hash = Sha1::from(format!("{}{salt}", self.id)).digest().bytes();
        let mut path = format!("{}/", self.realm_id);
        for byte in hash {
            write!(&mut path, "{byte:02x}").expect("writing to a String succeeds");
        }
        path.push_str(".original");
        path
    }

    fn new_base(&self, salt: &str) -> String {
        avatar_storage::base_path(self.id, self.avatar_version, self.realm_id, salt)
    }
}

enum Storage {
    Local(File),
    S3(s3::Bucket),
}

impl Storage {
    fn open(location: &Location<'_>) -> Result<Self> {
        match location {
            Location::Local(path) => {
                let root = path.ok_or("Pass LOCAL_AVATARS_DIR to copy legacy user avatars")?;
                Ok(Self::Local(local_files::open_root(root)?))
            }
            Location::S3(bucket) => Ok(Self::S3(s3::Bucket::from_environment(bucket)?)),
        }
    }

    fn copy(&self, avatar: &Avatar, salt: &str) -> Result<bool> {
        let original_key = avatar.legacy_original(salt);
        let prefix = avatar.new_base(salt);
        let new_original = format!("{prefix}.original");
        let small = format!("{prefix}.png");
        let medium = format!("{prefix}-medium.png");
        match self {
            Self::Local(root) => {
                if local_files::open_optional(root, &medium)?.is_some()
                    && local_files::open_optional(root, &small)?.is_some()
                    && local_files::open_optional(root, &new_original)?.is_some()
                {
                    return Ok(true);
                }
                let Some(file) = local_files::open_optional(root, &original_key)? else {
                    return Ok(false);
                };
                let original = read_bounded(&file)?;
                let Some([small_image, medium_image]) = render(&original) else {
                    return Ok(false);
                };
                for (path, data) in [
                    (new_original, original),
                    (small, small_image),
                    (medium, medium_image),
                ] {
                    let (directory, name) = path.rsplit_once('/').expect("generated avatar path");
                    local_files::replace_image(root, directory, name, &data)?;
                }
            }
            Self::S3(bucket) => {
                if bucket.avatar_exists(&medium)?
                    && bucket.avatar_exists(&small)?
                    && bucket.avatar_exists(&new_original)?
                {
                    return Ok(true);
                }
                let Some(source) = bucket.download(&original_key, true, None)? else {
                    return Ok(false);
                };
                let original = read_bounded(source.file())?;
                let Some([small_image, medium_image]) = render(&original) else {
                    return Ok(false);
                };
                bucket.write_migrated_avatar(
                    &new_original,
                    &original,
                    &source,
                    avatar.avatar_version,
                    true,
                )?;
                bucket.write_migrated_avatar(
                    &small,
                    &small_image,
                    &source,
                    avatar.avatar_version,
                    false,
                )?;
                bucket.write_migrated_avatar(
                    &medium,
                    &medium_image,
                    &source,
                    avatar.avatar_version,
                    false,
                )?;
            }
        }
        Ok(true)
    }
}

fn render(original: &[u8]) -> Option<[Vec<u8>; 2]> {
    Some([
        local_image_resize::render_first_frame(original, Shape::Square(100))?,
        local_image_resize::render_first_frame(original, Shape::Square(500))?,
    ])
}

pub(super) fn migrate(database: &str, location: &Location<'_>) -> Result<()> {
    let query = format!(
        r"SELECT {COPY_PENDING} AS copy_pending \gset
          \if :copy_pending
          SELECT 'pending';
          SELECT row_to_json(avatar) FROM (
              SELECT id, realm_id, avatar_version FROM zulip.zerver_userprofile
              WHERE avatar_source = 'U' ORDER BY id
          ) AS avatar;
          \endif"
    );
    let updates = table_export::read_query(database.into(), query.as_bytes(), &[], |reader| {
        let mut rows = reader.lines();
        let Some(pending) = rows.next().transpose()? else {
            return Ok(None);
        };
        if pending != "pending" {
            return Err("Invalid legacy avatar upgrade result".into());
        }
        let mut rows = rows.peekable();
        let mut updates = Vec::new();
        if rows.peek().is_some() {
            if !local_image_resize::available() {
                return Err("Copying legacy user avatars requires libvips 42".into());
            }
            let storage = Storage::open(location)?;
            let salt = legacy_salt(location)?;
            for row in rows {
                let avatar: Avatar = serde_json::from_str(&row?)?;
                let missing = !storage.copy(&avatar, &salt)?;
                if missing {
                    eprintln!("Replaced unreadable legacy avatar for user {}", avatar.id);
                }
                write_copy_line(
                    &mut updates,
                    "avatar",
                    &serde_json::to_string(&Update { avatar, missing })?,
                )?;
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
          LOCK TABLE zulip.zerver_userprofile IN SHARE ROW EXCLUSIVE MODE;
          CREATE TEMP TABLE copied_legacy_avatar (kind text, fields jsonb) ON COMMIT DROP;
          COPY pg_temp.copied_legacy_avatar FROM STDIN;"
    );
    run_sql(database, &[
        start.as_bytes(), b"\n", &updates, br"\.
DO $copy$
BEGIN
    IF EXISTS (
        SELECT FROM pg_temp.copied_legacy_avatar AS copy
        FULL JOIN (SELECT id, realm_id, avatar_version FROM zulip.zerver_userprofile WHERE avatar_source = 'U')
            AS avatar ON avatar.id = (copy.fields->>'id')::integer
        WHERE avatar.id IS NULL OR copy.fields IS NULL
            OR avatar.avatar_version IS DISTINCT FROM (copy.fields->>'avatar_version')::smallint
            OR avatar.realm_id IS DISTINCT FROM (copy.fields->>'realm_id')::integer
    ) THEN
        RAISE EXCEPTION 'A legacy avatar changed while its media was being copied';
    END IF;
END
$copy$;
WITH changed AS (
    UPDATE zulip.zerver_userprofile AS profile SET avatar_source = 'G', avatar_version = profile.avatar_version + 1
    FROM pg_temp.copied_legacy_avatar AS copy
    WHERE profile.id = (copy.fields->>'id')::integer AND (copy.fields->>'missing')::boolean
    RETURNING profile.id, profile.realm_id
)
INSERT INTO zulip.zerver_realmauditlog (realm_id, modified_user_id, event_type, event_time, extra_data, backfilled)
SELECT realm_id, id, 123, clock_timestamp(), jsonb_build_object('avatar_source', 'G'), false FROM changed;
INSERT INTO zulip.django_migrations (app, name, applied)
VALUES ('zerver', '0544_copy_avatar_images', clock_timestamp());
\endif
",
    ])
}
