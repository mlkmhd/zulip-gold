use std::sync::LazyLock;

use regex::Regex;
use tokio_postgres::{Error, Transaction};

use super::scheduled_body::Body;

// manifest_and_get_user_upload_previews scans the Markdown source before
// parsing blocks. Even an upload inside a code span can queue a thumbnail.
static UPLOAD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"/user_uploads/(\d+/[/\p{L}\p{N}_.-]+)").expect("valid upload path pattern")
});

#[derive(serde::Serialize)]
pub(super) struct Thumbnail {
    id: i64,
    path_id: String,
}

pub(super) async fn prepare(
    tx: &Transaction<'_>,
    realm: i32,
    body: &mut Body,
    inline_images: Option<bool>,
) -> Result<Option<Vec<Thumbnail>>, Error> {
    let mut jobs = Vec::new();
    if !body.content.contains("/user_uploads/") {
        return Ok(Some(jobs));
    }
    let paths: Vec<_> = UPLOAD
        .captures_iter(&body.content)
        .map(|c| c.extract::<1>().1[0])
        .collect();
    if paths.is_empty() {
        return Ok(Some(jobs));
    }
    let rows = tx
        .query(
            "SELECT a.id, a.path_id, a.content_type, a.original_width_px, a.original_height_px,
                a.thumbnail_metadata = '[]'::jsonb AS pending, r.inline_image_preview
         FROM zulip.zerver_imageattachment a
         JOIN zulip.zerver_realm r ON r.id = a.realm_id
         WHERE a.realm_id = $1 AND a.path_id = ANY($2)
         ORDER BY a.id LIMIT 17",
            &[&realm, &paths],
        )
        .await?;
    if rows.len() > 16 {
        return Ok(None);
    }
    for row in rows {
        let Some(enabled) = inline_images else {
            return Ok(None);
        };
        let path: String = row.try_get("path_id")?;
        let pending: bool = row.try_get("pending")?;
        if enabled
            && row.try_get::<_, bool>("inline_image_preview")?
            && body.uploads.contains(&path)
            && (!pending
                || append_placeholder(
                    body,
                    &path,
                    row.try_get("content_type")?,
                    row.try_get("original_width_px")?,
                    row.try_get("original_height_px")?,
                )
                .is_none())
        {
            return Ok(None);
        }
        if pending {
            jobs.push(Thumbnail {
                id: row.try_get("id")?,
                path_id: path,
            });
        }
    }
    Ok(Some(jobs))
}

fn append_placeholder(
    body: &mut Body,
    path: &str,
    mime: Option<&str>,
    width: i32,
    height: i32,
) -> Option<()> {
    // Limit this layout to one standalone link. Other block layouts
    // have different insertion points and title rules.
    let url = format!("/user_uploads/{path}");
    let title = body
        .content
        .strip_prefix('[')?
        .strip_suffix(&format!("]({url})"))?;
    if !title
        .chars()
        .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '.' | '-'))
        || body.html != format!(r#"<p><a href="{url}">{title}</a></p>"#)
    {
        return None;
    }
    let kind = match mime {
        Some(value) if !value.is_empty() => {
            if !value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"/+.-_".contains(&b))
            {
                return None;
            }
            format!(r#" data-original-content-type="{value}""#)
        }
        _ => String::new(),
    };
    body.html.push_str(&format!("\n<div class=\"message_inline_image\"><a href=\"{url}\" title=\"{title}\"><img class=\"image-loading-placeholder\"{kind} data-original-dimensions=\"{width}x{height}\" src=\"/static/images/loading/loader-black.svg\"></a></div>"));
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::scheduled_emoji::Emoji;

    fn body(text: &str) -> Body {
        Body::render(text.to_owned(), None, &Emoji::default()).unwrap()
    }

    #[test]
    fn scans_raw_paths_before_rendering() {
        let content = "`/user_uploads/1/a-b.png` [عکس](/user_uploads/1/تصویر.jpg?x=3) /user_uploads/tmp/a.txt";
        let paths: Vec<_> = UPLOAD
            .captures_iter(content)
            .map(|c| c.extract::<1>().1[0])
            .collect();
        assert_eq!(paths, ["1/a-b.png", "1/تصویر.jpg"]);
    }

    #[test]
    fn pending_preview_requires_a_single_safe_link() {
        let mut image = body("[عکس](/user_uploads/1/photo.png)");
        append_placeholder(&mut image, "1/photo.png", None, 640, 480).unwrap();
        assert!(image.html.contains("data-original-dimensions=\"640x480\""));
        assert!(!image.html.contains("data-original-content-type"));
        let mut invalid = body("[file](/user_uploads/1/pic.txt)");
        assert!(
            append_placeholder(&mut invalid, "1/pic.txt", Some("x\" onload=\"y"), 1, 2).is_none()
        );
        for text in [
            "> [file](/user_uploads/1/pic.txt)",
            "See [file](/user_uploads/1/pic.txt)",
            "[a](/user_uploads/1/pic.txt) [b](/user_uploads/1/pic.txt)",
        ] {
            assert!(append_placeholder(&mut body(text), "1/pic.txt", None, 1, 2).is_none());
        }
    }
}
