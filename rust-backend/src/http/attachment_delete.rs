use std::{fs, io, net::SocketAddr, path::Path, sync::Arc};

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio_postgres::{Error, Transaction, error::SqlState};

use crate::{local_image_resize::AttachmentImage, memcached};

use super::{
    local_storage::{Deletion, LocalStorage},
    realm_write::RealmWrite,
};

pub(super) const PATH: &str = "/api/v1/attachments/{id}";
pub(super) const SESSION_PATH: &str = "/json/attachments/{id}";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    max_file_bytes: Option<i32>,
    root: std::path::PathBuf,
    address: SocketAddr,
    key_prefixes: Vec<String>,
}

pub(super) struct Storage {
    max_file_bytes: Option<i32>,
    root: LocalStorage,
    address: SocketAddr,
    key_prefixes: Vec<String>,
}

impl Storage {
    pub fn from_file(path: &Path) -> io::Result<Self> {
        let manifest: Manifest = serde_json::from_slice(&fs::read(path)?)?;
        if manifest.key_prefixes.is_empty() || manifest.key_prefixes.iter().any(String::is_empty) {
            return Err(io::Error::other("Missing attachment cache prefixes"));
        }
        for prefix in &manifest.key_prefixes {
            memcached::validate_key(&format!("{prefix}realm_used_upload_space:{}", i32::MAX))?;
        }
        if !memcached::ping(manifest.address)? {
            return Err(io::Error::other("Attachment cache did not respond"));
        }
        Ok(Self {
            max_file_bytes: manifest.max_file_bytes,
            root: LocalStorage::open(&manifest.root)?,
            address: manifest.address,
            key_prefixes: manifest.key_prefixes,
        })
    }

    pub fn max_file_bytes(&self) -> Option<i32> {
        self.max_file_bytes
    }

    pub fn root(&self) -> &LocalStorage {
        &self.root
    }

    pub async fn invalidate(&self, realm: i32) -> io::Result<()> {
        let address = self.address;
        let keys: Vec<_> = self
            .key_prefixes
            .iter()
            .map(|prefix| format!("{prefix}realm_used_upload_space:{realm}"))
            .collect();
        tokio::task::spawn_blocking(move || memcached::delete_keys(address, &keys)).await?
    }
}

pub(super) struct Prepared<'a> {
    pub transaction: Transaction<'a>,
    pub file: Deletion,
    pub metadata: Deletion,
    pub thumbnails: Vec<Deletion>,
    pub event: Value,
}

pub(super) async fn prepare<'tx>(
    transaction: Transaction<'tx>,
    actor: i32,
    realm: i32,
    id: i64,
    storage: Arc<Storage>,
    delete_thumbnails: bool,
) -> Result<Option<Prepared<'tx>>, Error> {
    let write = RealmWrite::lock(transaction, actor, realm).await?;
    if !write.has_actor() {
        return Ok(None);
    }
    let tx = &write.transaction;
    let row = match tx
        .query_opt(
            "SELECT path_id,content_type FROM zulip.zerver_attachment a
         WHERE a.id=$1 AND a.owner_id=$2 AND a.realm_id=$3
         FOR UPDATE OF a NOWAIT",
            &[&id, &actor, &realm],
        )
        .await
    {
        Ok(row) => row,
        Err(error) if error.code() == Some(&SqlState::LOCK_NOT_AVAILABLE) => return Ok(None),
        Err(error) => return Err(error),
    };
    let Some(row) = row else {
        return Ok(None);
    };
    let path: String = row.try_get(0)?;
    let content_type: Option<String> = row.try_get(1)?;
    let supported_image = content_type
        .as_deref()
        .and_then(AttachmentImage::from_mime)
        .is_some();
    if content_type.is_some_and(|mime| mime.to_ascii_lowercase().starts_with("image/"))
        && !supported_image
    {
        return Ok(None);
    }
    let claimed: bool = tx.query_one(
        "SELECT EXISTS(SELECT 1 FROM zulip.zerver_attachment_messages WHERE attachment_id=$1)
             OR EXISTS(SELECT 1 FROM zulip.zerver_attachment_scheduled_messages WHERE attachment_id=$1)",
        &[&id],
    ).await?.try_get(0)?;
    if claimed || !supported_path(&path, realm, actor) {
        return Ok(None);
    }
    // The thumbnail worker takes this same row lock before it opens the
    // source file. A queued job will find the image row gone after commit.
    let image_lock = if delete_thumbnails {
        "FOR UPDATE"
    } else {
        "FOR UPDATE NOWAIT"
    };
    let image_query = format!(
        "SELECT id,realm_id,thumbnail_metadata='[]'::jsonb AS pending
         FROM zulip.zerver_imageattachment WHERE path_id=$1 {image_lock}"
    );
    let image_row = match tx.query_opt(&image_query, &[&path]).await {
        Ok(row) => row,
        Err(error) if error.code() == Some(&SqlState::LOCK_NOT_AVAILABLE) => return Ok(None),
        Err(error) => return Err(error),
    };
    let image_id = match image_row {
        Some(image)
            if supported_image
                && image.try_get::<_, i32>("realm_id")? == realm
                && (delete_thumbnails || image.try_get::<_, bool>("pending")?) =>
        {
            Some(image.try_get::<_, i64>("id")?)
        }
        Some(_) => return Ok(None),
        None => None,
    };
    let Ok(Ok((file, metadata, thumbnails))) =
        tokio::task::spawn_blocking(move || -> io::Result<_> {
            let thumbnail_directory = format!("files/thumbnail/{path}");
            let thumbnails = if delete_thumbnails && image_id.is_some() {
                storage.root.plan_delete_directory(&thumbnail_directory)?
            } else {
                if !storage.root.plan_delete(&thumbnail_directory)?.is_missing() {
                    return Err(io::Error::from(io::ErrorKind::Unsupported));
                }
                Vec::new()
            };
            let file = storage.root.plan_delete(&format!("files/{path}"))?;
            let metadata = storage.root.plan_delete(&format!("files/{path}.info"))?;
            Ok((file, metadata, thumbnails))
        })
        .await
    else {
        return Ok(None);
    };
    if let Some(image_id) = image_id {
        tx.execute(
            "DELETE FROM zulip.zerver_imageattachment WHERE id=$1",
            &[&image_id],
        )
        .await?;
    }
    tx.execute("DELETE FROM zulip.zerver_attachment WHERE id=$1", &[&id])
        .await?;
    let usage = realm_upload_usage(tx, realm).await?;
    let event = json!({"type":"attachment", "op":"remove", "attachment":{"id":id}, "upload_space_used":usage});
    Ok(Some(Prepared {
        transaction: write.transaction,
        file,
        metadata,
        thumbnails,
        event,
    }))
}

pub(super) async fn realm_upload_usage(tx: &Transaction<'_>, realm: i32) -> Result<i64, Error> {
    tx.query_one(
        "WITH last_count AS (
             SELECT value,end_time FROM zulip.analytics_realmcount
              WHERE realm_id=$1 AND property='upload_quota_used_bytes::day' AND subgroup IS NULL
              ORDER BY end_time DESC LIMIT 1
         )
         SELECT COALESCE((SELECT value FROM last_count),0) + COALESCE(sum(size),0)
         FROM zulip.zerver_attachment WHERE realm_id=$1
            AND create_time >= COALESCE((SELECT end_time FROM last_count), '-infinity')",
        &[&realm],
    )
    .await?
    .try_get(0)
}

fn supported_path(path: &str, realm: i32, actor: i32) -> bool {
    let mut parts = path.split('/');
    let (Some(realm_id), Some(bucket), Some(token), Some(filename), None) = (
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    ) else {
        return false;
    };
    realm_id == realm.to_string()
        && (bucket == actor.to_string()
            || (!bucket.is_empty()
                && bucket.len() <= 2
                && bucket.bytes().all(|byte| byte.is_ascii_hexdigit())))
        && token.len() == 24
        && token
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        && !filename.is_empty()
        && !filename.to_ascii_lowercase().ends_with(".info")
        && filename
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let target = if browser {
        "@zulip_django_attachment_delete_web"
    } else {
        "@zulip_django_attachment_delete_api"
    };
    (StatusCode::NOT_IMPLEMENTED, [("x-accel-redirect", target)]).into_response()
}

#[cfg(test)]
mod tests {
    use super::supported_path;

    #[test]
    fn accepts_the_authenticated_users_resumable_attachment_path() {
        let path = "2/123/abcdefghijklmnopqrstuvwx/attachment.txt";
        assert!(supported_path(path, 2, 123));
        assert!(!supported_path(path, 2, 124));
        assert!(!supported_path(path, 3, 123));
        assert!(supported_path(
            "2/ab/abcdefghijklmnopqrstuvwx/attachment.txt",
            2,
            123
        ));
    }
}
