use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;
use tokio_postgres::{Error, Transaction};

use super::{
    ScheduledWriteConfig,
    scheduled_body::{
        Body, attribute, external_image_link, external_video_link, image_path, video_path,
    },
    website_preview_metadata::web_url,
};
use crate::{
    markdown_media::VideoPreviewProxy,
    markdown_preview_urls::{corrected_image_source, dropbox_plan, github_image_url, youtube_id},
    mime_types::bare_content_type,
};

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

impl Thumbnail {
    pub(super) fn new(id: i64, path_id: String) -> Self {
        Self { id, path_id }
    }
}

pub(super) async fn prepare(
    tx: &Transaction<'_>,
    realm: i32,
    body: &mut Body,
    config: &ScheduledWriteConfig,
) -> Result<Option<Vec<Thumbnail>>, Error> {
    let mut jobs = Vec::new();
    let explicit = body.html.contains("<zulip-media ");
    let has_inline_media = TOKEN.captures_iter(&body.html).any(|token| {
        token.get(2).is_some_and(|href| {
            let href = href.as_str();
            is_video_link(href) || contains_inline_external_link(href)
        })
    });
    let paths: Vec<_> = UPLOAD
        .captures_iter(&body.content)
        .map(|c| c.extract::<1>().1[0])
        .collect();
    if paths.is_empty() && !has_inline_media {
        return Ok((!explicit).then_some(jobs));
    }
    let rows = if paths.is_empty() {
        Vec::new()
    } else {
        tx.query(
            "SELECT a.id, a.path_id, a.content_type, a.original_width_px, a.original_height_px,
                a.frames, a.thumbnail_metadata::text AS metadata, r.inline_image_preview
         FROM zulip.zerver_imageattachment a
         JOIN zulip.zerver_realm r ON r.id = a.realm_id
         WHERE a.realm_id = $1 AND a.path_id = ANY($2)
         ORDER BY a.id",
            &[&realm, &paths],
        )
        .await?
    };
    // The preview limit applies only to generated HTML. Every distinct
    // pending image in the source still needs a job in database ID order.
    let mut images = HashMap::new();
    let mut automatic = false;
    for row in &rows {
        let Some(enabled) = config.inline_image_preview else {
            return Ok(None);
        };
        let path: &str = row.try_get("path_id")?;
        let metadata: &str = row.try_get("metadata")?;
        automatic = enabled && row.try_get::<_, bool>("inline_image_preview")?;
        if body.uploads.contains(path) {
            images.insert(
                path,
                Image {
                    mime: row.try_get("content_type")?,
                    width: row.try_get("original_width_px")?,
                    height: row.try_get("original_height_px")?,
                    frames: row.try_get("frames")?,
                    metadata,
                },
            );
        }
        if metadata == "[]" {
            jobs.push(Thumbnail {
                id: row.try_get("id")?,
                path_id: path.to_owned(),
            });
        }
    }
    // Django guesses video MIME types from the entire href, including
    // query and fragment. The attachment lookup uses the bare path.
    if rows.is_empty() && has_inline_media {
        let Some(enabled) = config.inline_image_preview else {
            return Ok(None);
        };
        automatic = enabled
            && tx
                .query_one(
                    "SELECT inline_image_preview FROM zulip.zerver_realm WHERE id = $1",
                    &[&realm],
                )
                .await?
                .try_get::<_, bool>(0)?;
    }

    let mut audio = HashSet::new();
    if explicit && images.len() < body.uploads.len() {
        let candidates: Vec<_> = body
            .uploads
            .iter()
            .map(String::as_str)
            .filter(|path| !images.contains_key(path) && paths.contains(path))
            .collect();
        let attachments = tx
            .query(
                "SELECT path_id, content_type FROM zulip.zerver_attachment
             WHERE realm_id = $1 AND path_id = ANY($2) AND content_type IS NOT NULL",
                &[&realm, &candidates],
            )
            .await?;
        for row in attachments {
            let Ok(mime) = bare_content_type(row.try_get("content_type")?) else {
                return Ok(None);
            };
            if AUDIO_TYPES.contains(&mime.as_str()) {
                audio.insert(row.try_get::<_, String>("path_id")?);
            }
        }
    }
    let external_proxy = config
        .video_preview_proxy
        .as_deref()
        .zip(config.realm_urls.get(&realm).map(String::as_str));
    Ok(render_media(body, &images, &audio, automatic, external_proxy).map(|()| jobs))
}

fn youtube(href: &str) -> Option<String> {
    if href.contains("&amp;") {
        youtube_id(&href.replace("&amp;", "&")).ok().flatten()
    } else {
        youtube_id(href).ok().flatten()
    }
}

pub(super) enum DropboxMedia {
    Inline { raw_url: String, video: bool },
    Deferred { folder: bool },
}

pub(super) fn dropbox_media(href: &str) -> Option<DropboxMedia> {
    let href = href.replace("&amp;", "&");
    let plan = dropbox_plan(&href).ok()??;
    if !web_url(&url::Url::parse(&href).ok()?) {
        return None;
    }
    let video = video_path(&plan.path);
    if plan.is_album || !(video || image_path(&plan.path)) {
        return Some(DropboxMedia::Deferred {
            folder: plan.is_album,
        });
    }
    Some(DropboxMedia::Inline {
        raw_url: plan.raw_url?,
        video,
    })
}

fn contains_inline_external_link(href: &str) -> bool {
    external_image_link(href)
        || external_video_link(href)
        || youtube(href).is_some()
        || matches!(dropbox_media(href), Some(DropboxMedia::Inline { .. }))
}

pub(super) fn contains_external_media(html: &str) -> bool {
    TOKEN.captures_iter(html).any(|token| {
        token
            .get(2)
            .is_some_and(|href| contains_inline_external_link(href.as_str()))
    })
}

fn is_video_link(href: &str) -> bool {
    href.strip_prefix("/user_uploads/")
        .map_or_else(|| external_video_link(href), video_path)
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

// Match the inline types in zerver/lib/mime_types.py.
const AUDIO_TYPES: &[&str] = &[
    "audio/aac",
    "audio/flac",
    "audio/mp4",
    "audio/mpeg",
    "audio/vnd.wave",
    "audio/wav",
    "audio/webm",
    "audio/x-wav",
];

fn transcode(metadata: &str, mime: Option<&str>) -> Option<String> {
    static INLINE: LazyLock<Vec<&str>> = LazyLock::new(|| {
        [
            AUDIO_TYPES,
            &[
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
            ],
        ]
        .concat()
    });
    if !crate::thumbnail_status::transcode_required(mime, &INLINE)? {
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

struct Image<'a> {
    mime: Option<&'a str>,
    width: i32,
    height: i32,
    frames: i32,
    metadata: &'a str,
}

// Match only tokens emitted by scheduled_body. Capture all links, since
// even ordinary web URLs count toward the automatic preview limit.
static TOKEN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r#"</?(?:p|blockquote|li|table)>|<(a|zulip-media)"#,
        r#"(?: class="(?:stream(?:-topic)?|message-link|message-reply-link)"(?: data-stream-id="[0-9]+")?)?"#,
        r#" href="([^"]+)"(?: title(?:="[^"]*")?)?>([^<]*)"#,
        r#"(?:<em>general chat</em>(?: @ 💬)?"#,
        r#"|<strong class="message-reply-sender" dir="auto">[^<]*</strong>"#,
        r#"<span class="message-reply-excerpt" dir="auto">[^<]*</span>)?</(?:a|zulip-media)>"#,
    ))
    .expect("valid scheduled upload token")
});

pub(super) fn use_native_attachment_links(body: &mut Body) {
    if body.html.contains("<zulip-media ") {
        body.html = TOKEN
            .replace_all(&body.html, |token: &regex::Captures<'_>| {
                if token
                    .get(1)
                    .is_some_and(|kind| kind.as_str() == "zulip-media")
                {
                    format!(r#"<a href="{}">{}</a>"#, &token[2], &token[3])
                } else {
                    token[0].to_owned()
                }
            })
            .into_owned();
    }
}

struct Link<'a> {
    depth: usize,
    slot: usize,
    href: &'a str,
    title: &'a str,
}

// Django walks the element tree breadth first. A shallower link wins
// over an earlier duplicate. A URL needs at least one unquoted occurrence
// to qualify, but its first occurrence in the walk determines placement.
fn render_media(
    body: &mut Body,
    images: &HashMap<&str, Image<'_>>,
    audio: &HashSet<String>,
    automatic: bool,
    external_proxy: Option<(&VideoPreviewProxy, &str)>,
) -> Option<()> {
    let source = &body.html;
    if !automatic && !source.contains("<zulip-media ") {
        return Some(());
    }
    let mut links = Vec::new();
    let mut unquoted = HashSet::new();
    let mut quotes = 0usize;
    let mut table = false;
    let mut items = Vec::new();
    let mut paragraph = None;
    // Every paragraph and list item has an insertion point. Headings
    // and table cells share the root slot at the end of the document.
    let mut slots = vec![source.len()];
    let mut edits = Vec::new();
    let mut rewritten = false;
    for token in TOKEN.captures_iter(source) {
        let span = token.get(0)?;
        match span.as_str() {
            "<blockquote>" => quotes += 1,
            "</blockquote>" => quotes = quotes.checked_sub(1)?,
            "<table>" => table = true,
            "</table>" => table = false,
            "<li>" => {
                items.push(slots.len());
                slots.push(0);
            }
            "</li>" => slots[items.pop()?] = span.start(),
            "<p>" => {
                paragraph = Some(slots.len());
                slots.push(0);
            }
            "</p>" => {
                slots[paragraph.take()?] =
                    span.end() + usize::from(source[span.end()..].starts_with('\n'))
            }
            _ => {
                let href = token.get(2)?.as_str();
                let title = token.get(3)?.as_str();
                if &token[1] == "zulip-media" {
                    let path = href.strip_prefix("/user_uploads/")?;
                    let element = if let Some(data) = images.get(path) {
                        rewritten |= data.metadata != "[]";
                        data.tag(path, Some(title))?
                    } else if audio.contains(path) {
                        let label = if title.is_empty() {
                            String::new()
                        } else {
                            format!(" {}", attribute("title", title))
                        };
                        format!(
                            r#"<audio controls preload="metadata" src="{href}"{label}></audio>"#
                        )
                    } else {
                        // Both the audio and image processors decline the
                        // element. Django leaves the escaped source in the
                        // paragraph but still considers its file for claims.
                        format!("![{title}]({href})")
                    };
                    edits.push((span.range(), element));
                } else if automatic {
                    if quotes == 0 {
                        unquoted.insert(href);
                    }
                    // A table cell is four levels below its container.
                    // Each list item adds a list and a li element.
                    let depth = quotes
                        + 2 * items.len()
                        + if table {
                            4
                        } else {
                            usize::from(paragraph.is_some() || items.is_empty())
                        };
                    let slot = paragraph.or_else(|| items.last().copied()).unwrap_or(0);
                    links.push(Link {
                        depth,
                        slot,
                        href,
                        title,
                    });
                }
            }
        }
    }

    if unquoted.len() <= 24 {
        links.sort_by_key(|link| link.depth);
        let last_links: HashSet<_> = links
            .iter()
            .filter(|link| link.slot != 0 && slots[link.slot] == source.len())
            .map(|link| link.href)
            .collect();
        let mut trailing = Vec::new();
        for Link {
            slot, href, title, ..
        } in links
        {
            if unquoted.remove(href) {
                // Video detection precedes image metadata lookup.
                let youtube = youtube(href);
                let mut raw_href = None;
                let (class, element) = if let Some(dropbox) = dropbox_media(href) {
                    let DropboxMedia::Inline { raw_url, video } = dropbox else {
                        continue;
                    };
                    let (proxy, realm) = external_proxy?;
                    let source = attribute("src", &proxy.source(&raw_url, realm).ok()?);
                    raw_href = Some(raw_url);
                    if video {
                        (
                            "message_inline_image message_inline_video",
                            format!(r#"<video preload="metadata" {source}></video>"#),
                        )
                    } else {
                        ("message_inline_image", format!("<img {source}>"))
                    }
                } else if let Some(id) = &youtube {
                    let Some((proxy, realm)) = external_proxy else {
                        continue;
                    };
                    let image = format!("https://i.ytimg.com/vi/{id}/mqdefault.jpg");
                    let source = proxy.source(&image, realm).ok()?;
                    (
                        "youtube-video message_inline_image",
                        format!("<img {}>", attribute("src", &source)),
                    )
                } else if is_video_link(href) {
                    let video_source = if external_video_link(href) {
                        let (proxy, realm) = external_proxy?;
                        let source = proxy.source(&href.replace("&amp;", "&"), realm).ok()?;
                        attribute("src", &source)
                    } else {
                        format!(r#"src="{href}""#)
                    };
                    (
                        "message_inline_image message_inline_video",
                        format!(r#"<video preload="metadata" {video_source}></video>"#),
                    )
                } else if external_image_link(href) {
                    let (proxy, realm) = external_proxy?;
                    let image = href.replace("&amp;", "&");
                    raw_href = corrected_image_source(&image).ok()?;
                    let target = raw_href.as_deref().unwrap_or(&image);
                    let raw = github_image_url(target).ok()?;
                    let source = proxy.source(raw.as_deref().unwrap_or(target), realm).ok()?;
                    (
                        "message_inline_image",
                        format!("<img {}>", attribute("src", &source)),
                    )
                } else if let Some(path) = href.strip_prefix("/user_uploads/")
                    && let Some(data) = images.get(path)
                {
                    rewritten |= data.metadata != "[]";
                    ("message_inline_image", data.tag(path, None)?)
                } else {
                    continue;
                };
                let anchor_attributes = if let Some(raw_url) = raw_href {
                    format!(
                        "{} {}",
                        attribute("href", &raw_url),
                        attribute("title", &raw_url)
                    )
                } else if let Some(id) = youtube {
                    format!(r#"{} href="{href}""#, attribute("data-id", &id))
                } else {
                    let title = if external_video_link(href) || external_image_link(href) {
                        attribute("title", &title.replace("&amp;", "&"))
                    } else {
                        attribute("title", title)
                    };
                    format!(r#"href="{href}" {title}"#)
                };
                let preview =
                    format!(r#"<div class="{class}"><a {anchor_attributes}>{element}</a></div>"#);
                let at = slots[slot];
                if at != source.len() {
                    edits.push((at..at, preview));
                } else if slot == 0 {
                    trailing.push((href, preview));
                } else {
                    // After a final paragraph Django skips over previews
                    // already appended to the root for URLs in this paragraph.
                    let index = trailing
                        .iter()
                        .take_while(|(url, _)| last_links.contains(url))
                        .count();
                    trailing.insert(index, (href, preview));
                }
            }
        }
        if !trailing.is_empty() {
            let end = source.len();
            let mut suffix = if body.ends_in_indented_code {
                "\n\n"
            } else {
                "\n"
            }
            .to_owned();
            for (_, image) in trailing {
                suffix.push_str(&image);
            }
            edits.push((end..end, suffix));
        }
    }
    let mut html = String::with_capacity(source.len());
    let mut start = 0;
    edits.sort_by_key(|(span, _)| span.start);
    for (span, replacement) in edits {
        html.push_str(source.get(start..span.start)?);
        html.push_str(&replacement);
        start = span.end;
    }
    html.push_str(&source[start..]);
    if html.contains("<zulip-media ") {
        return None;
    }
    // rewrite_thumbnailed_images serializes the whole document with
    // BeautifulSoup only when a ready image replaces a placeholder.
    // That collapses whitespace after indented code, outside the pre.
    if rewritten && html.contains("</pre></div>\n\n") {
        html = html.replace("</pre></div>\n\n", "</pre></div>\n");
    }
    if rewritten && html.contains(r#"<img alt="""#) {
        html = html.replace(r#"<img alt="""#, "<img alt");
    }
    body.html = html;
    Some(())
}

impl Image<'_> {
    fn tag(&self, path: &str, alt: Option<&str>) -> Option<String> {
        let Self {
            mime,
            width,
            height,
            frames,
            metadata,
        } = *self;
        let explicit = alt.is_some();
        let url = format!("/user_uploads/{path}");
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
        let mut image = if let Some(title) = alt {
            format!("<img {}", attribute("alt", title))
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
        Some(image)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::scheduled_emoji::Emoji;

    fn render_image(
        body: &mut Body,
        path: &str,
        mime: Option<&str>,
        width: i32,
        height: i32,
        frames: i32,
        metadata: &str,
    ) -> Option<()> {
        let image = Image {
            mime,
            width,
            height,
            frames,
            metadata,
        };
        render_media(
            body,
            &HashMap::from([(path, image)]),
            &HashSet::new(),
            true,
            None,
        )
    }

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
    fn audio_requires_an_explicit_embed_and_matching_metadata() {
        let path = "1/voice.txt";
        let text = "[sound](/user_uploads/1/voice.txt) ![](/user_uploads/1/voice.txt)";
        let mut missing = body(text);
        render_media(&mut missing, &HashMap::new(), &HashSet::new(), true, None).unwrap();
        assert_eq!(
            missing.html,
            r#"<p><a href="/user_uploads/1/voice.txt">sound</a> ![](/user_uploads/1/voice.txt)</p>"#
        );
        let mut message = body(text);
        render_media(
            &mut message,
            &HashMap::new(),
            &HashSet::from([path.to_owned()]),
            false,
            None,
        )
        .unwrap();
        assert_eq!(
            message.html,
            r#"<p><a href="/user_uploads/1/voice.txt">sound</a> <audio controls preload="metadata" src="/user_uploads/1/voice.txt"></audio></p>"#
        );
    }

    #[test]
    fn video_previews_share_the_image_limit_and_quote_rules() {
        let link = "[Video](/user_uploads/1/movie.MOV)";
        for (text, enabled, count) in [
            (link.to_owned(), false, 0),
            (format!("> {link}"), true, 0),
            (format!("{link} {link}"), true, 1),
            (
                "[Clip](/user_uploads/1/movie.mp4?download=1)".to_owned(),
                true,
                0,
            ),
            ("[Clip](/user_uploads/1/movie.mp4#t=4)".to_owned(), true, 0),
            (
                "[Clip](/user_uploads/1/a.txt?name=a.mp4)".to_owned(),
                true,
                1,
            ),
            (
                "[Clip](/user_uploads/1/a.txt#clip.webm)".to_owned(),
                true,
                1,
            ),
            (
                "[Clip](/user_uploads/1/a.txt#clip.MPG4.gz)".to_owned(),
                true,
                1,
            ),
            ("[Clip](/user_uploads/1/clip.mp4.bz2)".to_owned(), true, 1),
            (
                format!(
                    "{link} {}",
                    (0..24)
                        .map(|i| format!("https://example.com/{i}"))
                        .collect::<Vec<_>>()
                        .join(" ")
                ),
                true,
                0,
            ),
        ] {
            let mut message = body(&text);
            render_media(
                &mut message,
                &HashMap::new(),
                &HashSet::new(),
                enabled,
                None,
            )
            .unwrap();
            assert_eq!(message.html.matches("<video ").count(), count);
        }
    }

    #[test]
    fn ready_images_minimize_empty_alt_text() {
        for (metadata, expected) in [("[]", r#"<img alt="" class="#), ("[{}]", "<img alt class=")] {
            let mut image = body("![](/user_uploads/1/a.png)");
            render_image(&mut image, "1/a.png", Some("image/png"), 1, 2, 1, metadata).unwrap();
            assert!(image.html.contains(expected));
        }
    }

    #[test]
    fn matching_image_attributes_are_minimized() {
        for metadata in ["[]", "[{}]"] {
            let mut image = body("[title](/user_uploads/1/a.png) ![alt](/user_uploads/1/a.png)");
            render_image(&mut image, "1/a.png", Some("image/png"), 1, 2, 1, metadata).unwrap();
            assert!(image.html.contains(" title><img"));
            assert!(image.html.contains("<img alt class="));
        }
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
    fn pending_preview_rejects_unsafe_metadata() {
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
    }

    #[test]
    fn previews_follow_paragraphs_and_use_the_shallowest_title() {
        let path = "1/pic.txt";
        let a = "[a](/user_uploads/1/pic.txt)";
        let b = "[b](/user_uploads/1/pic.txt)";
        let mut image = body(&format!("> {b}\n\nSee {a} {b}\n\n{b}"));
        render_image(&mut image, path, None, 1, 2, 1, "[]").unwrap();
        assert_eq!(image.html.matches("message_inline_image").count(), 1);
        assert!(image.html.contains("title=\"a\""));
        assert!(image.html.contains("</a></div><p><a"));
        let mut quoted = body(&format!("> {b}"));
        render_image(&mut quoted, path, None, 1, 2, 1, "[]").unwrap();
        assert!(!quoted.html.contains("<img"));
    }

    #[test]
    fn list_previews_are_local_and_shallower_duplicates_win() {
        let path = "1/pic.txt";
        let a = "[a](/user_uploads/1/pic.txt)";
        let b = "[b](/user_uploads/1/pic.txt)";
        let mut image = body(&format!("- {a}\n  - {b}"));
        render_image(&mut image, path, None, 1, 2, 1, "[]").unwrap();
        assert!(
            image
                .html
                .contains("</ul>\n<div class=\"message_inline_image\">")
        );
        assert!(image.html.contains("title=\"a\""));
        assert_eq!(image.html.matches("<img ").count(), 1);
        let mut image = body(&format!("- {a}\n\n{b}"));
        render_image(&mut image, path, None, 1, 2, 1, "[]").unwrap();
        assert!(
            image
                .html
                .contains("</p>\n<div class=\"message_inline_image\">")
        );
        assert!(image.html.contains("title=\"b\""));
        assert_eq!(image.html.matches("<img ").count(), 1);
    }

    #[test]
    fn heading_and_table_previews_follow_the_last_block() {
        let path = "1/pic.txt";
        let link = "[a](/user_uploads/1/pic.txt)";
        for first in [format!("# {link}"), format!("|a|b|\n|-|-|\n|{link}|text|")] {
            let mut image = body(&format!("{first}\n\n    code"));
            render_image(&mut image, path, None, 1, 2, 1, "[]").unwrap();
            assert!(
                image
                    .html
                    .contains("</pre></div>\n\n<div class=\"message_inline_image\">")
            );
        }
    }

    #[test]
    fn preview_limit_counts_distinct_unquoted_links() {
        let path = "1/pic.txt";
        for count in [23, 24] {
            let mut text = String::from("> example.org\n\n[a](/user_uploads/1/pic.txt)");
            for i in 0..count {
                text.push_str(&format!(" [d](https://example.com/{i})"));
            }
            text.push_str(" [again](https://example.com/0)");
            let mut image = body(&text);
            render_image(&mut image, path, None, 1, 2, 1, "[]").unwrap();
            assert_eq!(image.html.contains("<img "), count == 23);
        }
    }

    #[test]
    fn explicit_images_require_metadata_and_ignore_preview_settings() {
        let path = "1/pic.png";
        let link = "[a](/user_uploads/1/pic.png)";
        let text = format!("Here !{link} {link} !{link}");
        let mut missing = body(&text);
        render_media(&mut missing, &HashMap::new(), &HashSet::new(), true, None).unwrap();
        assert_eq!(missing.html.matches(&format!("!{link}")).count(), 2);
        let mut image = body(&text);
        let data = Image {
            mime: None,
            width: 1,
            height: 2,
            frames: 1,
            metadata: "[]",
        };
        render_media(
            &mut image,
            &HashMap::from([(path, data)]),
            &HashSet::new(),
            false,
            None,
        )
        .unwrap();
        assert_eq!(image.html.matches("<img ").count(), 2);
        assert!(!image.html.contains("message_inline_image"));
        assert!(!image.html.contains("zulip-media"));
    }

    #[test]
    fn missing_previews_preserve_source_and_attachment_candidates() {
        let mut missing =
            body("![Video](/user_uploads/1/movie.mp4) ![](/user_uploads/1/voice.txt?t=2&dl=1)");
        render_media(
            &mut missing,
            &HashMap::new(),
            &HashSet::from(["1/voice.txt".to_owned()]),
            true,
            None,
        )
        .unwrap();
        assert_eq!(
            missing.html,
            "<p>![Video](/user_uploads/1/movie.mp4) ![](/user_uploads/1/voice.txt?t=2&amp;dl=1)</p>"
        );
        assert_eq!(
            missing.uploads.into_iter().collect::<Vec<_>>(),
            ["1/movie.mp4", "1/voice.txt"]
        );
    }

    #[test]
    fn only_ready_images_reserialize_whitespace_after_code() {
        let path = "1/pic.png";
        for (metadata, whitespace) in [("[]", "\n\n"), ("[{}]", "\n")] {
            let mut image = body("Here [a](/user_uploads/1/pic.png)\n\n    code\n\nEnd");
            render_image(&mut image, path, Some("image/png"), 1, 2, 1, metadata).unwrap();
            assert!(
                image
                    .html
                    .ends_with(&format!("</pre></div>{whitespace}<p>End</p>"))
            );
        }
    }

    #[test]
    fn previews_keep_link_order_across_different_uploads() {
        let data = || Image {
            mime: None,
            width: 3,
            height: 4,
            frames: 1,
            metadata: "[]",
        };
        let images = HashMap::from([("1/a.png", data()), ("1/b.png", data())]);
        let mut image = body("Here [b](/user_uploads/1/b.png) [a](/user_uploads/1/a.png)");
        render_media(&mut image, &images, &HashSet::new(), true, None).unwrap();
        let previews = image.html.split_once("</p>\n").unwrap().1;
        assert!(previews.contains("</div><div"));
        assert!(previews.find("title=\"b\"").unwrap() < previews.find("title=\"a\"").unwrap());
    }
}
