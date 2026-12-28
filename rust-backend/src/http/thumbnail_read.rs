use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use tokio_postgres::{Error, Transaction};

use crate::thumbnail_status::{FormatKey, ThumbnailReadinessConfig};

use super::attachment_url::{Access, Selection};

pub(super) const PATH: &str = "/api/v1/thumbnail/status/{realm_id}/{*filename}";
pub(super) const SESSION_PATH: &str = "/json/thumbnail/status/{realm_id}/{*filename}";

pub(super) enum Preparation {
    Ready(bool),
    InvalidAttachment,
    Delegate,
}

pub(super) async fn prepare(
    tx: &Transaction<'_>,
    attachment: &Selection,
    actor: i32,
    realm: i32,
    policy: &ThumbnailReadinessConfig,
    native: bool,
) -> Result<Preparation, Error> {
    let invalid = if native {
        Preparation::InvalidAttachment
    } else {
        Preparation::Delegate
    };
    if !matches!(
        attachment.check_access(tx, actor, realm).await?,
        Access::Allowed
    ) {
        return Ok(invalid);
    }
    let Some(row) = tx
        .query_opt(
            "SELECT content_type, frames, original_width_px, original_height_px,
                thumbnail_metadata::text AS metadata
           FROM zulip.zerver_imageattachment WHERE path_id=$1",
            &[&attachment.path_id()],
        )
        .await?
    else {
        return Ok(invalid);
    };
    let Ok(metadata) = serde_json::from_str(row.try_get("metadata")?) else {
        return Ok(Preparation::Delegate);
    };
    Ok(policy
        .ready(
            &metadata,
            row.try_get("content_type")?,
            i64::from(row.try_get::<_, i32>("frames")?),
            i64::from(row.try_get::<_, i32>("original_width_px")?),
            i64::from(row.try_get::<_, i32>("original_height_px")?),
        )
        .map_or(Preparation::Delegate, Preparation::Ready))
}

pub(super) async fn stored_content_type(
    tx: &Transaction<'_>,
    attachment: &Selection,
    format: &FormatKey,
) -> Result<Option<String>, Error> {
    let variant = serde_json::json!({
        "extension": format.extension,
        "max_width": format.width,
        "max_height": format.height,
        "animated": format.animated,
    });
    let Some(row) = tx
        .query_opt(
            "SELECT variant->>'content_type'
               FROM zulip.zerver_imageattachment
               CROSS JOIN LATERAL jsonb_array_elements(
                   CASE WHEN jsonb_typeof(thumbnail_metadata) = 'array'
                        THEN thumbnail_metadata ELSE '[]'::jsonb END
               ) AS thumbnail(variant)
               WHERE path_id=$1 AND variant @> $2::text::jsonb
               LIMIT 1",
            &[&attachment.path_id(), &variant.to_string()],
        )
        .await?
    else {
        return Ok(None);
    };
    row.try_get(0)
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let target = if browser {
        "@zulip_django_thumbnail_status_web"
    } else {
        "@zulip_django_thumbnail_status_api"
    };
    (StatusCode::NOT_IMPLEMENTED, [("x-accel-redirect", target)]).into_response()
}
