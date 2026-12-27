use std::{io, sync::Arc, time::SystemTime};

use axum::{
    Router,
    extract::{Path, State},
    http::{HeaderMap, Method, StatusCode, Uri},
    response::Response,
    routing::get,
};
use tokio_postgres::Transaction;

use super::{Login, native_host, native_session};
use crate::http::{
    attachment_native_file_response::{self, Metadata},
    attachment_url::{Access, Selection},
};

pub(super) fn routes(router: Router<Arc<Login>>) -> Router<Arc<Login>> {
    router
        .route("/user_uploads/{realm_id}/{*filename}", get(download))
        .route(
            "/user_uploads/download/{realm_id}/{*filename}",
            get(download),
        )
        .route("/user_uploads/temporary/{token}/{filename}", get(temporary))
}

async fn download(
    State(state): State<Arc<Login>>,
    headers: HeaderMap,
    method: Method,
    uri: Uri,
) -> Result<Response, StatusCode> {
    let path = uri
        .path()
        .strip_prefix("/user_uploads/download/")
        .or_else(|| uri.path().strip_prefix("/user_uploads/"))
        .ok_or(StatusCode::NOT_FOUND)?;
    let selection = Selection::from_path_id(path).ok_or(StatusCode::NOT_FOUND)?;
    let Some(user) = native_session(&state, &headers).await? else {
        return Err(StatusCode::UNAUTHORIZED);
    };
    respond(state, selection, Some(user), &headers, method, uri).await
}

async fn temporary(
    State(state): State<Arc<Login>>,
    Path((token, filename)): Path<(String, String)>,
    headers: HeaderMap,
    method: Method,
    uri: Uri,
) -> Result<Response, StatusCode> {
    if !native_host(&state, &headers) {
        return Err(StatusCode::BAD_REQUEST);
    }
    let selection =
        Selection::from_temporary_link(&token, &filename, &state.sessions, SystemTime::now())
            .ok_or(StatusCode::NOT_FOUND)?;
    respond(state, selection, None, &headers, method, uri).await
}

async fn respond(
    state: Arc<Login>,
    selection: Selection,
    user: Option<i32>,
    headers: &HeaderMap,
    method: Method,
    uri: Uri,
) -> Result<Response, StatusCode> {
    let Some(storage) = state.native_uploads.as_ref() else {
        return Err(StatusCode::NOT_FOUND);
    };
    let mut database = state
        .database
        .writer()
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let tx = database
        .transaction()
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let metadata = attachment(&tx, &selection, user, state.realm_id).await?;
    tx.commit()
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;

    drop(database);

    let download = uri.path().starts_with("/user_uploads/download/")
        || uri.query().is_some_and(|query| {
            form_urlencoded::parse(query.as_bytes())
                .any(|(key, value)| key == "download" && value != "0")
        });
    let response = attachment_native_file_response::serve(
        Arc::clone(storage),
        selection.path_id(),
        metadata,
        headers,
        method == Method::HEAD,
        download,
    )
    .await
    .map_err(|error| match error.kind() {
        io::ErrorKind::NotFound | io::ErrorKind::InvalidInput => StatusCode::NOT_FOUND,
        _ => StatusCode::SERVICE_UNAVAILABLE,
    })?;
    Ok(response)
}

async fn attachment(
    tx: &Transaction<'_>,
    selection: &Selection,
    user: Option<i32>,
    realm: i32,
) -> Result<Metadata, StatusCode> {
    if let Some(user) = user {
        match selection
            .check_access(tx, user, realm)
            .await
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
        {
            Access::Allowed => {}
            Access::Forbidden => return Err(StatusCode::FORBIDDEN),
            Access::Missing => return Err(StatusCode::NOT_FOUND),
        }
    }
    let row = tx
        .query_opt(
            "SELECT file_name,content_type FROM zulip.zerver_attachment WHERE path_id=$1",
            &[&selection.path_id()],
        )
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
        .ok_or(StatusCode::NOT_FOUND)?;
    Ok(Metadata {
        name: row
            .try_get(0)
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?,
        content_type: row
            .try_get(1)
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?,
    })
}
