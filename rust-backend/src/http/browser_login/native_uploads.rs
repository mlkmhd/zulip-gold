use std::{borrow::Cow, io, sync::Arc, time::SystemTime};

use axum::{
    Router,
    extract::{Path, State},
    http::{HeaderMap, Method, StatusCode, Uri, header},
    response::Response,
    routing::get,
};
use tokio_postgres::Transaction;

use super::{Login, native_host, native_session};
use crate::{
    http::{
        attachment_native_file_response::{self, Metadata},
        attachment_url::{Access, Selection},
        thumbnail_read::{self, VariantSelection},
    },
    thumbnail_status::FormatKey,
};

const THUMBNAIL_PREFIX: &str = "/user_uploads/thumbnail/";

pub(super) fn routes(router: Router<Arc<Login>>) -> Router<Arc<Login>> {
    router
        .route("/user_uploads/{realm_id}/{*filename}", get(download))
        .route(
            "/user_uploads/download/{realm_id}/{*filename}",
            get(download),
        )
        .route(
            "/user_uploads/thumbnail/{realm_id}/{*filename}",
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
    let (path, variant) = if let Some(path) = uri.path().strip_prefix(THUMBNAIL_PREFIX) {
        let (original, name) = path.rsplit_once('/').ok_or(StatusCode::NOT_FOUND)?;
        let format = FormatKey::from_name(name).ok_or(StatusCode::NOT_FOUND)?;
        (original, Some(format))
    } else {
        let path = uri
            .path()
            .strip_prefix("/user_uploads/download/")
            .or_else(|| uri.path().strip_prefix("/user_uploads/"))
            .ok_or(StatusCode::NOT_FOUND)?;
        (path, None)
    };
    let selection = Selection::from_path_id(path).ok_or(StatusCode::NOT_FOUND)?;
    let Some(user) = native_session(&state, &headers).await? else {
        return Err(StatusCode::UNAUTHORIZED);
    };
    respond(state, selection, Some(user), variant, &headers, method, uri).await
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
    respond(state, selection, None, None, &headers, method, uri).await
}

async fn respond(
    state: Arc<Login>,
    selection: Selection,
    user: Option<i32>,
    variant: Option<FormatKey>,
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
    let mut metadata = attachment(&tx, &selection, user, state.realm_id).await?;
    let selected = if let Some(variant) = variant {
        let accept = headers
            .get(header::ACCEPT)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("*/*");
        Some(
            thumbnail_read::select_variant(&tx, &selection, variant, accept)
                .await
                .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
                .ok_or(StatusCode::NOT_FOUND)?,
        )
    } else {
        None
    };
    tx.commit()
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    drop(database);

    let path = if let Some(selected) = selected {
        let (variant, content_type) = match selected {
            VariantSelection::Stored(variant, mime) => (variant, mime),
            VariantSelection::Pending(variant, id) => {
                let renderer = state
                    .thumbnail_renderer
                    .as_ref()
                    .ok_or(StatusCode::NOT_FOUND)?;
                if !renderer
                    .render(&state.database, id, &variant)
                    .await
                    .map_err(|error| {
                        eprintln!("Could not generate an on-demand thumbnail: {error}");
                        StatusCode::SERVICE_UNAVAILABLE
                    })?
                {
                    return Err(StatusCode::NOT_FOUND);
                }
                (variant, "image/webp".to_owned())
            }
        };
        let filename = variant.filename();
        let path = format!("thumbnail/{}/{filename}", selection.path_id());
        metadata = Metadata {
            name: filename,
            content_type: Some(content_type),
        };
        Cow::Owned(path)
    } else {
        Cow::Borrowed(selection.path_id())
    };
    let download = uri.path().starts_with("/user_uploads/download/")
        || uri.query().is_some_and(|query| {
            form_urlencoded::parse(query.as_bytes())
                .any(|(key, value)| key == "download" && value != "0")
        });
    let response = attachment_native_file_response::serve(
        Arc::clone(storage),
        &path,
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
