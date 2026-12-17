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

use super::{
    attachment_delete::{Storage, realm_upload_usage},
    local_images,
    realm_write::RealmWrite,
    scheduled_previews::Thumbnail,
};

pub(super) const PATH: &str = "/api/v1/user_uploads";
pub(super) const SESSION_PATH: &str = "/json/user_uploads";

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
}

pub(super) struct Prepared<'a> {
    pub transaction: Transaction<'a>,
    pub path_id: String,
    pub event: Value,
    pub thumbnail: Option<Thumbnail>,
}

impl Input {
    pub async fn from_multipart(request: Request, max_bytes: usize) -> Option<Self> {
        let mut multipart = Multipart::from_request(request, &()).await.ok()?;
        let field = multipart.next_field().await.ok()??;
        let filename = field.file_name()?.to_owned();
        if filename.len() > 255
            || filename.contains("--")
            || !filename.bytes().next()?.is_ascii_alphanumeric()
            || !filename
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
            || field.headers().contains_key("content-transfer-encoding")
        {
            return None;
        }
        let mime = match field.content_type()? {
            "text/plain" => "text/plain",
            "application/octet-stream" => "application/octet-stream",
            "image/png" => "image/png",
            _ => return None,
        };
        let data = field.bytes().await.ok()?;
        if data.len() > max_bytes || multipart.next_field().await.ok()?.is_some() {
            return None;
        }
        let content_type = match mime {
            "text/plain" if data.is_empty() => mime,
            "text/plain"
                if data.len() < 32 * 1024
                    && data
                        .iter()
                        .all(|byte| byte.is_ascii_graphic() || byte.is_ascii_whitespace()) =>
            {
                "text/plain; charset=\"ascii\""
            }
            "text/plain" => return None,
            "image/png" if !data.starts_with(b"\x89PNG\r\n\x1a\n") => return None,
            _ => mime,
        };
        Some(Self {
            filename,
            content_type,
            data,
        })
    }

    pub async fn prepare<'tx>(
        &self,
        transaction: Transaction<'tx>,
        actor: i32,
        realm: i32,
    ) -> Result<Option<Prepared<'tx>>, Error> {
        let write = RealmWrite::lock(transaction, actor, realm).await?;
        if !write.has_actor() {
            return Ok(None);
        }
        let tx = &write.transaction;
        let Some(row) = tx.query_opt(
            "SELECT custom_upload_quota_gb::bigint FROM zulip.zerver_realm WHERE id=$1 AND plan_type=1",
            &[&realm],
        ).await? else { return Ok(None); };
        let size = i32::try_from(self.data.len()).expect("maximum upload size fits i32");
        let usage = realm_upload_usage(tx, realm).await?;
        if let Some(quota) = row.try_get::<_, Option<i64>>(0)?
            && i128::from(usage) + i128::from(size) > (i128::from(quota) << 30)
        {
            return Ok(None);
        }
        let dimensions = if self.content_type == "image/png" {
            let source = self.data.clone();
            let Ok(Some(dimensions)) =
                tokio::task::spawn_blocking(move || local_images::png_dimensions(&source)).await
            else {
                return Ok(None);
            };
            Some(dimensions)
        } else {
            None
        };
        let bucket: u8 = rand::random();
        let token = Alphanumeric.sample_string(&mut rand::rng(), 24);
        let suffix = if self.filename.to_ascii_lowercase().ends_with(".info") {
            "-file"
        } else {
            ""
        };
        let path_id = format!("{realm}/{bucket:x}/{token}/{}{suffix}", self.filename);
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
        let thumbnail = if let Some([width, height]) = dimensions {
            let image = tx.query_one(
                "INSERT INTO zulip.zerver_imageattachment
                 (path_id, realm_id, content_type, original_width_px, original_height_px, frames, thumbnail_metadata)
                 VALUES ($1,$2,$3,$4,$5,1,'[]'::jsonb) RETURNING id",
                &[&path_id, &realm, &self.content_type, &width, &height],
            ).await?;
            Some(Thumbnail::new(image.try_get(0)?, path_id.clone()))
        } else {
            None
        };
        let event = json!({"type":"attachment", "op":"add", "upload_space_used":realm_upload_usage(tx, realm).await?,
            "attachment":{"id":id, "name":self.filename, "path_id":path_id, "size":size,
                          "create_time":create_time, "message_ids":[]}});
        Ok(Some(Prepared {
            transaction: write.transaction,
            path_id,
            event,
            thumbnail,
        }))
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

pub(super) fn django_fallback(browser: bool) -> Response {
    let target = if browser {
        "@zulip_django_attachment_upload_web"
    } else {
        "@zulip_django_attachment_upload_api"
    };
    (StatusCode::NOT_IMPLEMENTED, [("x-accel-redirect", target)]).into_response()
}
