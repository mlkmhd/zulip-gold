use std::{io::Read, net::SocketAddr, sync::Arc};

use axum::{
    Extension,
    body::{Bytes, to_bytes},
    extract::{ConnectInfo, Request, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use rand::distr::{Alphanumeric, SampleString};
use serde_json::{Value, json};

use super::{UserReads, native_events};
use crate::http::{
    attachment_upload::{Input, Prepared, within_quota},
    attachment_url::Selection,
};

mod types;

use types::{Hook, Phase, Upload};

pub(in crate::http) const PATH: &str = "/_zulip_rust/tus-hook";
pub(in crate::http) const AUTH_PATH: &str = "/_zulip_rust/tus-auth";

pub(in crate::http) async fn authorize(
    State(state): State<UserReads>,
    Extension(ConnectInfo(peer)): Extension<ConnectInfo<SocketAddr>>,
    headers: HeaderMap,
) -> StatusCode {
    if !peer.ip().is_loopback() {
        return StatusCode::NOT_FOUND;
    }
    let browser = !headers.contains_key(header::AUTHORIZATION);
    let Ok((actor, realm)) = native_events::authenticate_upload(&state, &headers, browser).await
    else {
        return StatusCode::UNAUTHORIZED;
    };
    let Some(path) = headers
        .get("x-zulip-tus-request")
        .and_then(|value| value.to_str().ok())
        .and_then(|uri| uri.split('?').next())
        .and_then(|path| path.strip_prefix("/api/v1/tus/"))
    else {
        return StatusCode::FORBIDDEN;
    };
    if path.is_empty() || actor_path(path, realm, actor).is_ok() {
        StatusCode::NO_CONTENT
    } else {
        StatusCode::FORBIDDEN
    }
}

pub(in crate::http) async fn handle(
    State(state): State<UserReads>,
    Extension(ConnectInfo(peer)): Extension<ConnectInfo<SocketAddr>>,
    request: Request,
) -> Response {
    if !peer.ip().is_loopback() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Ok(payload) = to_bytes(request.into_body(), 64 * 1024).await else {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    };
    let Ok(hook) = serde_json::from_slice::<Hook>(&payload) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let phase = hook.phase;
    match process(&state, hook).await {
        Ok(value) => json_response(value),
        Err(status) => reject(phase, status),
    }
}

fn reject(phase: Phase, status: StatusCode) -> Response {
    if matches!(phase, Phase::PreTerminate) {
        return json_response(json!({"RejectTermination": true}));
    }
    let message = status.canonical_reason().unwrap_or("Upload failed");
    json_response(json!({
        "RejectUpload": true,
        "HttpResponse": {
            "StatusCode": status.as_u16(),
            "Body": json!({"message": message}).to_string(),
            "Header": {"Content-Type": "application/json"},
        },
    }))
}

fn json_response(value: Value) -> Response {
    (
        [(header::CONTENT_TYPE, "application/json")],
        value.to_string(),
    )
        .into_response()
}

const UNAVAILABLE: StatusCode = StatusCode::SERVICE_UNAVAILABLE;

async fn process(state: &UserReads, hook: Hook) -> Result<Value, StatusCode> {
    let config = state
        .attachment_upload
        .as_ref()
        .ok_or(StatusCode::NOT_FOUND)?;
    let mut headers = hook
        .event
        .request
        .authentication_headers()
        .ok_or(StatusCode::BAD_REQUEST)?;
    let host = headers
        .remove("x-zulip-upload-host")
        .ok_or(StatusCode::BAD_REQUEST)?;
    let browser = !headers.contains_key(header::AUTHORIZATION);
    if browser
        && !same_origin(
            &headers,
            host.to_str().map_err(|_| StatusCode::BAD_REQUEST)?,
        )
    {
        return Err(StatusCode::FORBIDDEN);
    }
    headers.insert(header::HOST, host);
    let (actor, realm) = native_events::authenticate_upload(state, &headers, browser)
        .await
        .map_err(|_| StatusCode::UNAUTHORIZED)?;
    let upload = hook.event.upload;
    let size = upload.size().ok_or(StatusCode::LENGTH_REQUIRED)?;
    if size > config.max_file_bytes as u64 {
        return Err(StatusCode::PAYLOAD_TOO_LARGE);
    }
    match (hook.phase, hook.event.request.method.as_str()) {
        (Phase::PreCreate, "POST") => {
            let mut writer = state.database.writer().await.map_err(|_| UNAVAILABLE)?;
            let tx = writer.transaction().await.map_err(|_| UNAVAILABLE)?;
            if !within_quota(&tx, realm, size)
                .await
                .map_err(|_| UNAVAILABLE)?
            {
                return Err(StatusCode::PAYLOAD_TOO_LARGE);
            }
            tx.commit().await.map_err(|_| UNAVAILABLE)?;
            let token = Alphanumeric.sample_string(&mut rand::rng(), 24);
            let name = path_filename(filename(&upload));
            let path = format!("{realm}/{actor}/{token}/{name}");
            Ok(json!({"ChangeFileInfo": {"ID": path}}))
        }
        (Phase::PreFinish, "PATCH" | "POST") => finish(state, actor, realm, upload).await,
        (Phase::PreTerminate, "DELETE") => {
            let path = actor_path(&upload.id, realm, actor)?;
            let database = state.database.client().await.map_err(|_| UNAVAILABLE)?;
            let claimed = database
                .query_one(
                    "SELECT EXISTS(SELECT 1 FROM zulip.zerver_attachment WHERE path_id=$1)
                    OR EXISTS(SELECT 1 FROM zulip.zerver_archivedattachment WHERE path_id=$1)",
                    &[&path.path_id()],
                )
                .await
                .map_err(|_| UNAVAILABLE)?
                .try_get::<_, bool>(0)
                .map_err(|_| UNAVAILABLE)?;
            Ok(json!({"RejectTermination": claimed}))
        }
        _ => Err(StatusCode::METHOD_NOT_ALLOWED),
    }
}

fn same_origin(headers: &HeaderMap, host: &str) -> bool {
    let expected = format!("https://{host}");
    let origins = headers.get_all(header::ORIGIN);
    let mut origins = origins.iter();
    if let Some(origin) = origins.next() {
        return origins.next().is_none() && origin.as_bytes() == expected.as_bytes();
    }
    // Some same-origin requests supply a Referer without a separate Origin.
    let referer = headers.get_all(header::REFERER);
    let mut referers = referer.iter();
    let Some(referer) = referers.next().and_then(|value| value.to_str().ok()) else {
        return false;
    };
    referers.next().is_none()
        && referer
            .strip_prefix(&expected)
            .is_some_and(|path| path.starts_with('/'))
}

fn actor_path(id: &str, realm: i32, actor: i32) -> Result<Selection, StatusCode> {
    let prefix = format!("{realm}/{actor}/");
    if !id.starts_with(&prefix) {
        return Err(StatusCode::NOT_FOUND);
    }
    Selection::from_path_id(id).ok_or(StatusCode::NOT_FOUND)
}

fn filename(upload: &Upload) -> &str {
    upload
        .meta_data
        .get("filename")
        .map(String::as_str)
        .filter(|name| !matches!(*name, "" | "." | ".."))
        .unwrap_or("uploaded-file")
}

fn path_filename(filename: &str) -> String {
    let mut name: String = filename
        .chars()
        .take(180)
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.') {
                ch
            } else {
                '-'
            }
        })
        .collect();
    if !name.starts_with(|ch: char| ch.is_ascii_alphanumeric()) {
        name.insert_str(0, "file-");
    }
    if name.to_ascii_lowercase().ends_with(".info") {
        name.push_str("-file");
    }
    name
}

async fn finish(
    state: &UserReads,
    actor: i32,
    realm: i32,
    upload: Upload,
) -> Result<Value, StatusCode> {
    let path = actor_path(&upload.id, realm, actor)?;
    let size = upload.entire_file_size().ok_or(StatusCode::CONFLICT)?;
    let config = state
        .attachment_upload
        .as_ref()
        .ok_or(StatusCode::NOT_FOUND)?;
    let database = state.database.client().await.map_err(|_| UNAVAILABLE)?;
    if let Some(row) = database.query_opt(
        "SELECT file_name FROM zulip.zerver_attachment WHERE path_id=$1 AND owner_id=$2 AND realm_id=$3",
        &[&path.path_id(), &actor, &realm],
    ).await.map_err(|_| UNAVAILABLE)? {
        return Ok(finished(path.path_id(), row.try_get(0).map_err(|_| UNAVAILABLE)?));
    }
    let filename = filename(&upload);
    let mime = upload
        .meta_data
        .get("filetype")
        .filter(|mime| !mime.is_empty())
        .map_or("application/octet-stream", String::as_str);
    let storage = Arc::clone(&config.storage);
    let name_on_disk = format!("files/{}", path.path_id());
    let data = tokio::task::spawn_blocking(move || {
        let file = storage.root().open_file(&name_on_disk)?;
        let mut bytes = Vec::new();
        file.take(size + 1).read_to_end(&mut bytes)?;
        Ok::<_, std::io::Error>(bytes)
    })
    .await
    .map_err(|_| UNAVAILABLE)?
    .map_err(|_| UNAVAILABLE)?;
    if data.len() as u64 != size {
        return Err(StatusCode::CONFLICT);
    }
    let input = Input::from_tus(filename.to_owned(), mime, Bytes::from(data))
        .ok_or(StatusCode::UNSUPPORTED_MEDIA_TYPE)?;
    let activity = state.activity.as_ref().ok_or(UNAVAILABLE)?;
    let queue = activity
        .notification_queue(realm, actor)
        .await
        .ok_or(UNAVAILABLE)?;
    let mut writer = state.database.writer().await.map_err(|_| UNAVAILABLE)?;
    let tx = writer.transaction().await.map_err(|_| UNAVAILABLE)?;
    let Prepared {
        transaction,
        event,
        thumbnail,
        ..
    } = input
        .prepare_existing_upload(tx, actor, realm, &path)
        .await
        .map_err(|_| UNAVAILABLE)?
        .ok_or(StatusCode::PAYLOAD_TOO_LARGE)?;
    config
        .storage
        .invalidate(realm)
        .await
        .map_err(|_| UNAVAILABLE)?;
    transaction.commit().await.map_err(|_| UNAVAILABLE)?;
    drop(writer);
    config
        .storage
        .invalidate(realm)
        .await
        .map_err(|_| UNAVAILABLE)?;
    activity
        .enqueue_thumbnails(thumbnail.as_slice())
        .await
        .map_err(|_| UNAVAILABLE)?;
    activity
        .notify_user(queue, actor, event)
        .await
        .map_err(|_| UNAVAILABLE)?;
    Ok(finished(path.path_id(), filename))
}

fn finished(path: &str, filename: &str) -> Value {
    json!({
        "HttpResponse": {
            "StatusCode": 200,
            "Body": json!({"url": format!("/user_uploads/{path}"), "filename": filename}).to_string(),
            "Header": {"Content-Type": "application/json"},
        },
    })
}
