use std::{env, fs::File, io::BufRead, path::Path};

use _zulip_backend::local_image_resize;
use serde::Deserialize;
use serde_json::json;

use super::{Result, local_files, s3, table_export, write_copy_line};

const PENDING: &str = "EXISTS (
    SELECT FROM zulip.django_migrations WHERE app = 'zerver'
    AND (substring(name FROM '^[0-9]{4}') BETWEEN '0553' AND '0616' OR name = '0001_squashed_0569')
) AND NOT EXISTS (
    SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0622_backfill_imageattachment_again'
)";
const APPLY: &str = include_str!("../../../sql/upgrade_zerver_0622_image_attachments.sql");

#[derive(Deserialize)]
struct Attachment {
    id: i64,
    path_id: String,
}

enum Storage {
    Local(File),
    S3(s3::Bucket),
}

impl Storage {
    fn open() -> Result<Self> {
        match (
            env::var_os("ZULIP_NATIVE_LOCAL_FILES_DIR"),
            env::var("ZULIP_NATIVE_S3_UPLOADS_BUCKET"),
        ) {
            (Some(directory), Err(env::VarError::NotPresent)) => {
                Ok(Self::Local(local_files::open_root(Path::new(&directory))?))
            }
            (None, Ok(bucket)) => Ok(Self::S3(s3::Bucket::from_environment(&bucket)?)),
            _ => Err("Specify one of ZULIP_NATIVE_LOCAL_FILES_DIR and ZULIP_NATIVE_S3_UPLOADS_BUCKET to backfill attachment images".into()),
        }
    }

    fn metadata(&self, key: &str) -> Result<Option<([i32; 2], i32)>> {
        match self {
            Self::Local(directory) => Ok(local_files::open_optional(directory, key)?
                .as_ref()
                .and_then(local_image_resize::stored_attachment_metadata)),
            Self::S3(bucket) => Ok(bucket
                .download(key, true, None)?
                .as_ref()
                .and_then(|object| local_image_resize::stored_attachment_metadata(object.file()))),
        }
    }
}

pub(super) fn prepare(database: &str) -> Result<Vec<u8>> {
    let candidates = format!(
        r"SELECT {PENDING} AS backfill_attachment_images \gset
          \if :backfill_attachment_images
          SELECT to_regclass('zulip.zerver_imageattachment') IS NOT NULL AS have_image_table \gset
          \if :have_image_table
          \set missing_image 'AND NOT EXISTS (SELECT FROM zulip.zerver_imageattachment AS image WHERE image.path_id = attachment.path_id)'
          \else
          \set missing_image ''
          \endif
          SELECT 'pending';
          SELECT row_to_json(candidate) FROM (
              SELECT attachment.id, attachment.path_id FROM zulip.zerver_attachment AS attachment
              WHERE attachment.id > 0 AND attachment.file_name ~ '[.](bmp|gif|jpe|jpeg|jpg|png|webp)$'
              :missing_image
              ORDER BY attachment.id
          ) AS candidate;
          \endif"
    );
    table_export::read_query(database.into(), candidates.as_bytes(), &[], |reader| {
        let mut rows = reader.lines().peekable();
        match rows.next().transpose()?.as_deref() {
            None => return Ok(Vec::new()),
            Some("pending") => {}
            Some(_) => return Err("Expected attachment backfill status".into()),
        }
        let mut sql = b"CREATE TEMP TABLE zulip_backfill_attachment_images (id bigint PRIMARY KEY, metadata jsonb) ON COMMIT DROP;
COPY pg_temp.zulip_backfill_attachment_images FROM STDIN;\n".to_vec();
        if rows.peek().is_some() {
            let storage = Storage::open()?;
            if !local_image_resize::available() {
                return Err("The attachment backfill requires libvips 42".into());
            }
            for row in rows {
                let attachment: Attachment = serde_json::from_str(&row?)?;
                if let Some(([width, height], frames)) = storage.metadata(&attachment.path_id)? {
                    let metadata = json!({"path": attachment.path_id, "width": width, "height": height, "frames": frames});
                    write_copy_line(&mut sql, &attachment.id.to_string(), &metadata.to_string())?;
                }
            }
        }
        sql.extend_from_slice(b"\\.\n");
        sql.extend_from_slice(APPLY.as_bytes());
        Ok(sql)
    })
}
