use std::sync::Arc;

use serde_json::{Value, json};
use tokio_postgres::{Error, Transaction, error::SqlState};

use super::{
    local_file_delete::{Deletion, LocalStorage},
    realm_exports::{self, Outcome},
    realm_write::RealmWrite,
};

pub(super) const PATH: &str = "/api/v1/export/realm/{id}";
pub(super) const SESSION_PATH: &str = "/json/export/realm/{id}";

pub(super) struct Prepared<'a> {
    pub transaction: Transaction<'a>,
    pub file: Deletion,
    pub event: Value,
    pub recipients: Vec<i32>,
}

pub(super) async fn prepare<'tx>(
    transaction: Transaction<'tx>,
    actor: i32,
    realm: i32,
    id: i64,
    origin: &str,
    root: Arc<LocalStorage>,
) -> Result<Option<Prepared<'tx>>, Error> {
    let write = RealmWrite::lock(transaction, actor, realm).await?;
    if !write.is_administrator() {
        return Ok(None);
    }
    let tx = &write.transaction;
    let row = match tx
        .query_opt(
            "SELECT export_path FROM zulip.zerver_realmexport WHERE realm_id=$1 AND id=$2
           AND status=3 FOR NO KEY UPDATE NOWAIT",
            &[&realm, &id],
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
    let path: Option<&str> = row.try_get(0)?;
    let Some(path) = path.and_then(|path| local_path(path, realm)) else {
        return Ok(None);
    };
    let Ok(Ok(file)) = tokio::task::spawn_blocking(move || root.plan_delete(&path)).await else {
        return Ok(None);
    };
    tx.execute(
        "WITH deleted AS (
            UPDATE zulip.zerver_realmexport SET status=5,date_deleted=clock_timestamp()
             WHERE id=$1 RETURNING date_deleted
         )
         INSERT INTO zulip.zerver_realmauditlog
            (realm_id,acting_user_id,event_type,event_time,extra_data,backfilled)
         SELECT $2,$3,230,date_deleted,jsonb_build_object('realm_export_id',$1::bigint),false FROM deleted",
        &[&id, &realm, &actor],
    ).await?;
    let Outcome::Exports(exports) = realm_exports::read(tx, actor, realm, origin).await? else {
        return Ok(None);
    };
    let recipients = realm_exports::admin_recipients(tx, realm).await?;
    if recipients.is_empty() {
        return Ok(None);
    }
    Ok(Some(Prepared {
        transaction: write.transaction,
        file,
        event: json!({"type":"realm_export", "exports":exports}),
        recipients,
    }))
}

fn local_path(export_path: &str, realm: i32) -> Option<String> {
    let path = export_path.strip_prefix("/user_avatars/")?;
    let suffix = path.strip_prefix(&format!("exports/{realm}/"))?;
    let (token, filename) = suffix.split_once('/')?;
    let valid_token = token.len() == 24
        && token
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'));
    let valid_filename = filename.starts_with("zulip-export-")
        && filename.ends_with(".tar.gz")
        && filename
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'));
    (valid_token && valid_filename).then(|| format!("avatars/{path}"))
}

pub(super) fn django_fallback(browser: bool) -> axum::response::Response {
    use axum::{http::StatusCode, response::IntoResponse};
    let target = if browser {
        "@zulip_django_realm_export_delete_web"
    } else {
        "@zulip_django_realm_export_delete_api"
    };
    (StatusCode::NOT_IMPLEMENTED, [("x-accel-redirect", target)]).into_response()
}
