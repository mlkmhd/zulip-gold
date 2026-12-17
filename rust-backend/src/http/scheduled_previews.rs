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
    let explicit = body.content.starts_with("![");
    let mut rendered = false;
    if !body.content.contains("/user_uploads/") {
        return Ok((!explicit).then_some(jobs));
    }
    let paths: Vec<_> = UPLOAD
        .captures_iter(&body.content)
        .map(|c| c.extract::<1>().1[0])
        .collect();
    if paths.is_empty() {
        return Ok((!explicit).then_some(jobs));
    }
    let rows = tx
        .query(
            "SELECT a.id, a.path_id, a.content_type, a.original_width_px, a.original_height_px,
                a.frames, a.thumbnail_metadata::text AS metadata, r.inline_image_preview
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
        let metadata: &str = row.try_get("metadata")?;
        // Explicit image markup does not depend on automatic preview settings.
        if body.uploads.contains(&path)
            && (explicit || (enabled && row.try_get::<_, bool>("inline_image_preview")?))
        {
            if render_image(
                body,
                &path,
                row.try_get("content_type")?,
                row.try_get("original_width_px")?,
                row.try_get("original_height_px")?,
                row.try_get("frames")?,
                metadata,
            )
            .is_none()
            {
                return Ok(None);
            }
            rendered = true;
        }
        if metadata == "[]" {
            jobs.push(Thumbnail {
                id: row.try_get("id")?,
                path_id: path,
            });
        }
    }
    Ok((!explicit || rendered).then_some(jobs))
}

// StoredThumbnailFormat in zerver/lib/thumbnail.py. Display selection
// uses the actual pixel area, but the URL uses the configured maxima.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredFormat {
    extension: String,
    max_width: i64,
    max_height: i64,
    animated: bool,
    width: i64,
    height: i64,
    #[serde(rename = "content_type")]
    _content_type: String,
    #[serde(rename = "byte_size")]
    _byte_size: i64,
}

fn transcode(metadata: &str, mime: Option<&str>) -> Option<String> {
    // Match the inline types in zerver/lib/mime_types.py.
    let inline = [
        "audio/aac",
        "audio/flac",
        "audio/mp4",
        "audio/mpeg",
        "audio/vnd.wave",
        "audio/wav",
        "audio/webm",
        "audio/x-wav",
        "application/pdf",
        "image/apng",
        "image/avif",
        "image/gif",
        "image/jpeg",
        "image/png",
        "image/webp",
        "text/plain",
        "video/mp4",
        "video/quicktime",
        "video/webm",
    ];
    if !crate::thumbnail_status::transcode_required(mime, &inline)? {
        return Some(String::new());
    }
    let formats: Vec<StoredFormat> = serde_json::from_str(metadata).ok()?;
    // Django uses the last of the equal-area entries after a stable sort.
    let largest = formats
        .into_iter()
        .max_by_key(|f| i128::from(f.width) * i128::from(f.height))?;
    if largest.extension.is_empty() || !largest.extension.bytes().all(|c| c.is_ascii_alphanumeric())
    {
        return None;
    }
    let suffix = if largest.animated { "-anim" } else { "" };
    Some(format!(
        r#" data-transcoded-image="{}x{}{}.{}""#,
        largest.max_width, largest.max_height, suffix, largest.extension
    ))
}

fn render_image(
    body: &mut Body,
    path: &str,
    mime: Option<&str>,
    width: i32,
    height: i32,
    frames: i32,
    metadata: &str,
) -> Option<()> {
    // Limit this layout to one standalone link. Other block layouts
    // have different insertion points and title rules.
    let url = format!("/user_uploads/{path}");
    let explicit = body.content.starts_with("![");
    let title = body
        .content
        .strip_prefix(if explicit { "![" } else { "[" })?
        .strip_suffix(&format!("]({url})"))?;
    if !title
        .chars()
        .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '.' | '-'))
        || body.html != format!(r#"<p><a href="{url}">{title}</a></p>"#)
    {
        return None;
    }
    let pending = metadata == "[]";
    let kind = match mime {
        Some("") if !pending => " data-original-content-type".to_owned(),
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
    let mut image = if explicit {
        format!(r#"<img alt="{title}""#)
    } else {
        "<img".to_owned()
    };
    image.push_str(match (explicit, pending) {
        (true, true) => r#" class="inline-image image-loading-placeholder""#,
        (true, false) => r#" class="inline-image""#,
        (false, true) => r#" class="image-loading-placeholder""#,
        (false, false) => "",
    });
    let animated = frames > 1 && !pending;
    if animated {
        image.push_str(r#" data-animated="true""#);
    }
    image.push_str(&format!(
        r#"{kind} data-original-dimensions="{width}x{height}""#
    ));
    if explicit {
        image.push_str(&format!(r#" data-original-src="{url}""#));
    }
    if pending {
        image.push_str(r#" src="/static/images/loading/loader-black.svg">"#);
    } else {
        image.push_str(&transcode(metadata, mime)?);
        // Django selects the first matching THUMBNAIL_OUTPUT_FORMATS
        // entry, independently of the size of the stored thumbnails.
        let variant = if animated {
            "840x560-anim.webp"
        } else {
            "840x560.webp"
        };
        image.push_str(&format!(
            r#" src="/user_uploads/thumbnail/{path}/{variant}">"#
        ));
    }
    if explicit {
        body.html = format!("<p>{image}</p>");
    } else {
        body.html.push_str(&format!("\n<div class=\"message_inline_image\"><a href=\"{url}\" title=\"{title}\">{image}</a></div>"));
    }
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
    fn ready_images_prefer_the_last_largest_transcode() {
        let metadata = serde_json::json!([
            {"max_width":1024,"max_height":768,"width":200,"height":120,"animated":false,"content_type":"image/webp","extension":"webp","byte_size":4321},
            {"max_width":840,"max_height":560,"width":240,"height":100,"animated":true,"content_type":"image/webp","extension":"webp","byte_size":1234},
        ]);
        assert_eq!(
            transcode(&metadata.to_string(), Some("image/tiff")).unwrap(),
            r#" data-transcoded-image="840x560-anim.webp""#
        );
        assert_eq!(
            transcode(&metadata.to_string(), Some("IMAGE/PNG")).unwrap(),
            ""
        );
        let mut unsafe_metadata = metadata;
        unsafe_metadata[1]["extension"] = serde_json::json!("x\" onload=\"y");
        assert!(transcode(&unsafe_metadata.to_string(), Some("image/tiff")).is_none());
        assert!(transcode("[{}]", Some("image/tiff")).is_none());
    }

    #[test]
    fn explicit_images_keep_the_original_source_in_the_tag() {
        let mut image = body("![Photo](/user_uploads/1/photo.png)");
        render_image(
            &mut image,
            "1/photo.png",
            Some("image/png"),
            640,
            480,
            1,
            "[{}]",
        )
        .unwrap();
        assert_eq!(
            image.html,
            r#"<p><img alt="Photo" class="inline-image" data-original-content-type="image/png" data-original-dimensions="640x480" data-original-src="/user_uploads/1/photo.png" src="/user_uploads/thumbnail/1/photo.png/840x560.webp"></p>"#
        );
    }

    #[test]
    fn pending_preview_requires_a_single_safe_link() {
        let mut image = body("[عکس](/user_uploads/1/photo.png)");
        render_image(&mut image, "1/photo.png", None, 640, 480, 1, "[]").unwrap();
        assert!(image.html.contains("data-original-dimensions=\"640x480\""));
        assert!(!image.html.contains("data-original-content-type"));
        let mut invalid = body("[file](/user_uploads/1/pic.txt)");
        assert!(
            render_image(
                &mut invalid,
                "1/pic.txt",
                Some("x\" onload=\"y"),
                1,
                2,
                1,
                "[]"
            )
            .is_none()
        );
        for text in [
            "> [file](/user_uploads/1/pic.txt)",
            "See [file](/user_uploads/1/pic.txt)",
            "[a](/user_uploads/1/pic.txt) [b](/user_uploads/1/pic.txt)",
        ] {
            assert!(render_image(&mut body(text), "1/pic.txt", None, 1, 2, 1, "[]").is_none());
        }
    }
}
