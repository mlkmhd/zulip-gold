use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use tokio_postgres::{Error, Transaction};

use crate::thumbnail_status::{FormatKey, StoredFormat, ThumbnailReadinessConfig, stored_variants};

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

fn closest_variant<'a>(
    variants: Vec<StoredFormat<'a>>,
    requested: &FormatKey,
    accept: &str,
) -> Option<StoredFormat<'a>> {
    variants
        .into_iter()
        .filter(|variant| FormatKey::from_name(&variant.key.filename()).is_some())
        .map(|variant| {
            let grade = (
                variant.key.animated != requested.animated,
                variant.key.extension != requested.extension,
                std::cmp::Reverse(
                    super::accept::preference(accept, variant.content_type)
                        .map_or(0, |(quality, _, _)| quality),
                ),
                requested.width.abs_diff(variant.key.width),
                variant.byte_size,
            );
            (grade, variant)
        })
        .min_by_key(|(grade, _)| *grade)
        .map(|(_, variant)| variant)
}

pub(super) enum VariantSelection {
    Stored(FormatKey, String),
    Pending(FormatKey, i64),
}

pub(super) async fn select_variant(
    tx: &Transaction<'_>,
    attachment: &Selection,
    requested: FormatKey,
    accept: &str,
) -> Result<Option<VariantSelection>, Error> {
    if let Some(content_type) = stored_content_type(tx, attachment, &requested).await? {
        return Ok(Some(VariantSelection::Stored(requested, content_type)));
    }
    let Some(row) = tx
        .query_opt(
            "SELECT id,frames,thumbnail_metadata::text FROM zulip.zerver_imageattachment WHERE path_id=$1",
            &[&attachment.path_id()],
        )
        .await?
    else {
        return Ok(None);
    };
    if super::thumbnail_worker::configured(&requested, row.try_get("frames")?) {
        return Ok(Some(VariantSelection::Pending(
            requested,
            row.try_get("id")?,
        )));
    }
    let Ok(metadata) = serde_json::from_str(row.try_get(2)?) else {
        return Ok(None);
    };
    let Some(variants) = stored_variants(&metadata) else {
        return Ok(None);
    };
    Ok(closest_variant(variants, &requested, accept)
        .map(|variant| VariantSelection::Stored(variant.key, variant.content_type.to_owned())))
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let target = if browser {
        "@zulip_django_thumbnail_status_web"
    } else {
        "@zulip_django_thumbnail_status_api"
    };
    (StatusCode::NOT_IMPLEMENTED, [("x-accel-redirect", target)]).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stored(name: &str, content_type: &'static str, byte_size: i64) -> StoredFormat<'static> {
        StoredFormat {
            key: FormatKey::from_name(name).unwrap(),
            content_type,
            byte_size,
        }
    }

    #[test]
    fn closest_variant_uses_animation_extension_accept_width_then_bytes() {
        let variants = || {
            vec![
                stored("710x560-anim.webp", "image/webp", 25),
                stored("730x560.jpeg", "image/jpeg", 50),
                stored("600x560.webp", "image/webp", 50),
                stored("680x560.png", "image/png", 100),
                stored("720x560.png", "image/png", 80),
            ]
        };
        let choose = |name, accept| {
            closest_variant(variants(), &FormatKey::from_name(name).unwrap(), accept)
                .unwrap()
                .key
                .filename()
        };
        assert_eq!(choose("700x560-anim.png", "*/*"), "710x560-anim.webp");
        assert_eq!(choose("700x560.webp", "image/jpeg"), "600x560.webp");
        assert_eq!(
            choose(
                "700x560.avif",
                "image/*;q=0.3,image/webp;q=0.2,image/jpeg;q=0.8"
            ),
            "730x560.jpeg"
        );
        assert_eq!(
            choose("700x560.avif", "IMAGE/JPEG, image/png;q=0.9994"),
            "730x560.jpeg"
        );
        assert_eq!(choose("700x560.png", "*/*"), "720x560.png");
        assert_eq!(choose("685x560.png", "*/*"), "680x560.png");
    }
}
