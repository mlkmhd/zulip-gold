use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use tokio_postgres::{Error, Transaction};

use crate::thumbnail_status::ThumbnailReadinessConfig;

pub(super) const PATH: &str = "/api/v1/thumbnail/status/{realm_id}/{*filename}";
pub(super) const SESSION_PATH: &str = "/json/thumbnail/status/{realm_id}/{*filename}";

pub(super) async fn ready(
    tx: &Transaction<'_>,
    path_id: &str,
    policy: &ThumbnailReadinessConfig,
) -> Result<Option<bool>, Error> {
    let Some(row) = tx
        .query_opt(
            "SELECT content_type, frames, original_width_px, original_height_px,
                thumbnail_metadata::text AS metadata
           FROM zulip.zerver_imageattachment WHERE path_id=$1",
            &[&path_id],
        )
        .await?
    else {
        return Ok(None);
    };
    let Ok(metadata) = serde_json::from_str(row.try_get("metadata")?) else {
        return Ok(None);
    };
    Ok(policy.ready(
        &metadata,
        row.try_get("content_type")?,
        i64::from(row.try_get::<_, i32>("frames")?),
        i64::from(row.try_get::<_, i32>("original_width_px")?),
        i64::from(row.try_get::<_, i32>("original_height_px")?),
    ))
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let target = if browser {
        "@zulip_django_thumbnail_status_web"
    } else {
        "@zulip_django_thumbnail_status_api"
    };
    (StatusCode::NOT_IMPLEMENTED, [("x-accel-redirect", target)]).into_response()
}
