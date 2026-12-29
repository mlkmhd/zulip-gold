use std::{io, path::Path, sync::Arc};

use axum::{
    body::Bytes,
    extract::{FromRequest, Multipart, Request},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use rand::distr::{Alphanumeric, SampleString};
use serde_json::{Value, json};
use tokio_postgres::{Error, Transaction, error::SqlState};

use crate::local_image_resize::{AttachmentImage, AttachmentMetadata, attachment_metadata};

use super::{
    attachment_delete::{Storage, realm_upload_usage},
    attachment_url::Selection,
    realm_write::RealmWrite,
    scheduled_previews::Thumbnail,
};

pub(super) const PATH: &str = "/api/v1/user_uploads";
pub(super) const SESSION_PATH: &str = "/json/user_uploads";

const UPLOAD_TYPES: &[&str] = &[
    "application/octet-stream",
    "application/pdf",
    "audio/aac",
    "audio/flac",
    "audio/mp4",
    "audio/mpeg",
    "audio/vnd.wave",
    "audio/wav",
    "audio/webm",
    "audio/x-wav",
    "image/avif",
    "image/gif",
    "image/heic",
    "image/jpeg",
    "image/png",
    "image/tiff",
    "image/webp",
    "text/plain",
    "video/mp4",
    "video/quicktime",
    "video/webm",
];

pub struct Config {
    pub(super) storage: Arc<Storage>,
    pub(super) max_file_bytes: usize,
}

impl Config {
    pub fn from_file(path: &Path) -> io::Result<Self> {
        let storage = Storage::from_file(path)?;
        let max_file_bytes = storage
            .max_file_bytes()
            .filter(|size| *size > 0)
            .ok_or_else(|| io::Error::other("Missing maximum file upload size"))?
            as usize;
        Ok(Self {
            storage: Arc::new(storage),
            max_file_bytes,
        })
    }

    pub(super) fn body_limit(&self) -> usize {
        self.max_file_bytes + 64 * 1024
    }
}

pub(super) struct Input {
    filename: String,
    content_type: &'static str,
    data: Bytes,
    image: Option<AttachmentImage>,
}

pub(super) struct Prepared<'a> {
    pub transaction: Transaction<'a>,
    pub path_id: String,
    pub event: Value,
    pub thumbnail: Option<Thumbnail>,
}

pub(super) struct Stored {
    pub id: i64,
    create_time: i64,
    thumbnail: Option<Thumbnail>,
}

impl Input {
    pub async fn from_multipart(request: Request, max_bytes: usize) -> Option<Self> {
        let mut multipart = Multipart::from_request(request, &()).await.ok()?;
        let field = multipart.next_field().await.ok()??;
        let filename = field.file_name()?.to_owned();
        if !valid_file_basename(&filename)
            || field.headers().contains_key("content-transfer-encoding")
        {
            return None;
        }
        // Django retains the declared MIME spelling. Only accept the exact common forms.
        let declared = field.headers().get("content-type")?.to_str().ok()?;
        let mime = UPLOAD_TYPES
            .iter()
            .copied()
            .find(|&known| known == declared)?;
        let data = field.bytes().await.ok()?;
        if data.len() > max_bytes || multipart.next_field().await.ok()?.is_some() {
            return None;
        }
        Self::from_buffer(filename, mime, data, false)
    }

    pub(super) fn from_tus(filename: String, mime: &str, data: Bytes) -> Option<Self> {
        if filename.is_empty()
            || filename.chars().count() > 255
            || filename.contains(['\0', '\r', '\n'])
        {
            return None;
        }
        let mime = UPLOAD_TYPES
            .iter()
            .copied()
            .find(|&known| known == mime)
            .unwrap_or("application/octet-stream");
        Self::from_buffer(filename, mime, data, true)
    }

    pub(super) fn from_email(filename: String, mime: &str, data: Vec<u8>) -> Option<Self> {
        let filename: String = filename
            .chars()
            .filter(|ch| !ch.is_control())
            .take(255)
            .collect();
        let filename = if filename.trim().is_empty() {
            "uploaded-file".into()
        } else {
            filename
        };
        let data = Bytes::from(data);
        let mime = UPLOAD_TYPES
            .iter()
            .copied()
            .find(|known| *known == mime)
            .unwrap_or("application/octet-stream");
        Self::from_buffer(filename.clone(), mime, data.clone(), true)
            .or_else(|| Self::from_buffer(filename, "application/octet-stream", data, false))
    }

    pub(super) fn email_path(&self, realm: i32) -> String {
        let (_, basename) = self
            .filename
            .rsplit_once(['/', '\\'])
            .unwrap_or(("", &self.filename));
        let name: String = basename
            .chars()
            .filter_map(|ch| {
                if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '.' | '-') {
                    Some(ch)
                } else if ch.is_whitespace() {
                    Some('-')
                } else {
                    None
                }
            })
            .take(220)
            .collect();
        let name = name.trim_start_matches(|ch: char| !ch.is_ascii_alphanumeric());
        new_path(
            realm,
            if name.is_empty() {
                "uploaded-file"
            } else {
                name
            },
        )
    }

    fn from_buffer(
        filename: String,
        mime: &'static str,
        data: Bytes,
        allow_utf8: bool,
    ) -> Option<Self> {
        let content_type = match mime {
            "text/plain" if data.is_empty() => mime,
            "text/plain" if data.starts_with(b"\xef\xbb\xbf") => {
                "text/plain; charset=\"UTF-8-SIG\""
            }
            "text/plain"
                if data.starts_with(b"\xff\xfe\x00\x00")
                    || data.starts_with(b"\x00\x00\xfe\xff") =>
            {
                "text/plain; charset=\"UTF-32\""
            }
            "text/plain" if data.starts_with(b"\xfe\xff\x00\x00") => return None,
            "text/plain" if data.starts_with(b"\xff\xfe") || data.starts_with(b"\xfe\xff") => {
                "text/plain; charset=\"UTF-16\""
            }
            "text/plain"
                if data.len() < 32 * 1024
                    && data
                        .iter()
                        .all(|byte| byte.is_ascii_graphic() || byte.is_ascii_whitespace()) =>
            {
                "text/plain; charset=\"ascii\""
            }
            "text/plain" if allow_utf8 && std::str::from_utf8(&data).is_ok() => {
                "text/plain; charset=\"utf-8\""
            }
            "text/plain" => return None,
            _ => mime,
        };
        let image = AttachmentImage::from_mime(mime);
        if image.is_some_and(|kind| !kind.matches(&data)) {
            return None;
        }
        Some(Self {
            filename,
            content_type,
            data,
            image,
        })
    }

    pub async fn prepare<'tx>(
        &self,
        transaction: Transaction<'tx>,
        actor: i32,
        realm: i32,
    ) -> Result<Option<Prepared<'tx>>, Error> {
        self.prepare_with_path(transaction, actor, realm, None)
            .await
    }

    pub(super) async fn prepare_existing_upload<'tx>(
        &self,
        transaction: Transaction<'tx>,
        actor: i32,
        realm: i32,
        path: &Selection,
    ) -> Result<Option<Prepared<'tx>>, Error> {
        self.prepare_with_path(transaction, actor, realm, Some(path))
            .await
    }

    async fn prepare_with_path<'tx>(
        &self,
        transaction: Transaction<'tx>,
        actor: i32,
        realm: i32,
        path: Option<&Selection>,
    ) -> Result<Option<Prepared<'tx>>, Error> {
        let write = RealmWrite::lock(transaction, actor, realm).await?;
        if !write.has_actor() {
            return Ok(None);
        }
        let path_id = path.map_or_else(
            || new_path(realm, &self.filename),
            |path| path.path_id().to_owned(),
        );
        let tx = &write.transaction;
        let Some(Stored {
            id,
            create_time,
            thumbnail,
        }) = self.insert(tx, actor, realm, &path_id).await?
        else {
            return Ok(None);
        };
        let event = json!({"type":"attachment", "op":"add", "upload_space_used":realm_upload_usage(tx, realm).await?,
            "attachment":{"id":id, "name":self.filename, "path_id":path_id, "size":self.data.len(),
                          "create_time":create_time, "message_ids":[]}});
        Ok(Some(Prepared {
            transaction: write.transaction,
            path_id,
            event,
            thumbnail,
        }))
    }

    pub(super) async fn insert(
        &self,
        tx: &Transaction<'_>,
        actor: i32,
        realm: i32,
        path_id: &str,
    ) -> Result<Option<Stored>, Error> {
        let size = i32::try_from(self.data.len()).expect("maximum upload size fits i32");
        if !within_quota(tx, realm, self.data.len() as u64).await? {
            return Ok(None);
        }
        let image_metadata = if let Some(kind) = self.image {
            let source = self.data.clone();
            let Ok(Some(metadata)) =
                tokio::task::spawn_blocking(move || attachment_metadata(&source, kind)).await
            else {
                return Ok(None);
            };
            Some(metadata)
        } else {
            None
        };
        let row = match tx.query_one(
            "INSERT INTO zulip.zerver_attachment
                (file_name,path_id,owner_id,realm_id,create_time,size,content_type,is_realm_public,is_web_public)
             VALUES ($1,$2,$3,$4,clock_timestamp(),$5,$6,false,false)
             RETURNING id, floor(extract(epoch FROM create_time))::bigint",
            &[&self.filename, &path_id, &actor, &realm, &size, &self.content_type],
        ).await {
            Ok(row) => row,
            Err(error) if error.code() == Some(&SqlState::UNIQUE_VIOLATION) => return Ok(None),
            Err(error) => return Err(error),
        };
        let id: i64 = row.try_get(0)?;
        let create_time: i64 = row.try_get(1)?;
        let thumbnail = if let Some(AttachmentMetadata {
            dimensions: [width, height],
            frames,
        }) = image_metadata
        {
            let image = tx.query_one(
                "INSERT INTO zulip.zerver_imageattachment
                 (path_id, realm_id, content_type, original_width_px, original_height_px, frames, thumbnail_metadata)
                 VALUES ($1,$2,$3,$4,$5,$6,'[]'::jsonb) RETURNING id",
                &[&path_id, &realm, &self.content_type, &width, &height, &frames],
            ).await?;
            Some(Thumbnail::new(image.try_get(0)?, path_id.to_owned()))
        } else {
            None
        };
        Ok(Some(Stored {
            id,
            create_time,
            thumbnail,
        }))
    }

    pub(super) fn save_local(&self, storage: &Storage, path_id: &str) -> io::Result<()> {
        storage
            .root()
            .create_file(&format!("files/{path_id}"), &self.data)
    }

    pub async fn save(&self, storage: Arc<Storage>, path_id: &str) -> io::Result<()> {
        let path = format!("files/{path_id}");
        let data = self.data.clone();
        tokio::task::spawn_blocking(move || storage.root().create_file(&path, &data)).await?
    }

    pub fn filename(&self) -> &str {
        &self.filename
    }
}

pub(super) async fn within_quota(
    tx: &Transaction<'_>,
    realm: i32,
    size: u64,
) -> Result<bool, Error> {
    let Some(row) = tx.query_opt(
        "SELECT custom_upload_quota_gb::bigint FROM zulip.zerver_realm WHERE id=$1 AND plan_type=1",
        &[&realm],
    ).await? else {
        return Ok(false);
    };
    let Some(quota) = row.try_get::<_, Option<i64>>(0)? else {
        return Ok(true);
    };
    let usage = realm_upload_usage(tx, realm).await?;
    Ok(i128::from(usage) + i128::from(size) <= (i128::from(quota) << 30))
}

fn valid_file_basename(filename: &str) -> bool {
    filename.len() <= 255
        && !filename.contains("--")
        && filename
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && filename
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

fn new_path(realm: i32, filename: &str) -> String {
    let bucket: u8 = rand::random();
    let token = Alphanumeric.sample_string(&mut rand::rng(), 24);
    let suffix = if filename.to_ascii_lowercase().ends_with(".info") {
        "-file"
    } else {
        ""
    };
    format!("{realm}/{bucket:x}/{token}/{filename}{suffix}")
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let target = if browser {
        "@zulip_django_attachment_upload_web"
    } else {
        "@zulip_django_attachment_upload_api"
    };
    (StatusCode::NOT_IMPLEMENTED, [("x-accel-redirect", target)]).into_response()
}
