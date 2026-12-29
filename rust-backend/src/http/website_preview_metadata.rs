//! Website card metadata from bounded HTML responses.

use std::{
    sync::LazyLock,
    time::{Duration, Instant},
};

use encoding_rs::{Encoding, UTF_8, WINDOWS_1252};
use scraper::{ElementRef, Html, Selector};
use url::Url;

use crate::{
    markdown_media::VideoPreviewProxy,
    outbound_post::{self, PostOptions},
};

use super::scheduled_body::attribute;

const REQUEST_TIME: Duration = Duration::from_secs(8);
const MAX_RESPONSE: usize = 512 * 1024;
const MAX_REDIRECTS: usize = 5;
const CA_BUNDLE: &str = "/etc/ssl/certs/ca-certificates.crt";

#[derive(Default)]
struct Metadata {
    title: Option<String>,
    description: Option<String>,
    image: Option<Url>,
}

pub(super) fn web_url(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
        && url.has_host()
        && url.username().is_empty()
        && url.password().is_none()
}

fn fetch(mut url: Url, proxy: &str, user_agent: &str) -> Option<(Url, String)> {
    let started = Instant::now();
    for _ in 0..=MAX_REDIRECTS {
        if !web_url(&url) {
            return None;
        }
        let remaining = REQUEST_TIME
            .checked_sub(started.elapsed())
            .filter(|time| !time.is_zero())?;
        let response = outbound_post::get(
            url.as_str(),
            vec![
                ("Accept".into(), "text/html".into()),
                ("User-Agent".into(), user_agent.into()),
            ],
            PostOptions {
                ca_bundle: CA_BUNDLE,
                proxy: Some((proxy, "preview")),
                connect_timeout: Some(remaining),
                deadline: Some(remaining),
                idle_timeout: Some(remaining),
                response_limit: Some(MAX_RESPONSE),
                decode_compression: true,
            },
        )
        .ok()?;
        let header = |name: &[u8]| {
            response
                .headers
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(name))
                .and_then(|(_, value)| std::str::from_utf8(value).ok())
        };
        if matches!(response.status, 301 | 302 | 303 | 307 | 308) {
            url = url.join(header(b"location")?).ok()?;
            continue;
        }
        if !(200..300).contains(&response.status) {
            return None;
        }
        let charset = if let Some(value) = header(b"content-type") {
            let mime = value.parse::<mime::Mime>().ok()?;
            if mime.type_() != mime::TEXT || mime.subtype() != mime::HTML {
                return None;
            }
            mime.get_param(mime::CHARSET)
                .and_then(|encoding| Encoding::for_label(encoding.as_str().as_bytes()))
        } else {
            None
        };
        let encoding = Encoding::for_bom(&response.body)
            .map(|(value, _)| value)
            .or(charset)
            .unwrap_or_else(|| {
                if std::str::from_utf8(&response.body).is_ok() {
                    UTF_8
                } else {
                    WINDOWS_1252
                }
            });
        let (body, _, _) = encoding.decode(&response.body);
        return Some((url, body.into_owned()));
    }
    None
}

static META: LazyLock<Selector> = LazyLock::new(|| Selector::parse("meta").expect("meta element"));
static TITLE: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("title").expect("title element"));
static HEADING_AND_PARAGRAPH: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("h1,p").expect("heading and paragraph elements"));

fn extract(url: &Url, body: &str) -> Metadata {
    let document = Html::parse_document(body);
    let mut metadata = Metadata::default();
    let mut generic_description = None;
    for tag in document.select(&META) {
        let Some(content) = tag.attr("content") else {
            continue;
        };
        match tag.attr("property") {
            Some("og:title") => metadata.title = Some(content.to_owned()),
            Some("og:description") => metadata.description = Some(content.to_owned()),
            Some("og:image") => {
                if let Ok(image) = url.join(content)
                    && !content.is_empty()
                    && web_url(&image)
                {
                    metadata.image = Some(image);
                }
            }
            _ => {}
        }
        if generic_description.is_none() && tag.attr("name") == Some("description") {
            generic_description = Some(content.to_owned());
        }
    }
    let text = |tag: ElementRef<'_>| {
        Some(tag.text().collect::<String>()).filter(|value| !value.is_empty())
    };
    let first_heading = document
        .select(&HEADING_AND_PARAGRAPH)
        .find(|tag| tag.value().name() == "h1");
    if metadata.title.is_none() {
        metadata.title = document
            .select(&TITLE)
            .next()
            .and_then(text)
            .or_else(|| first_heading.and_then(text));
    }
    if metadata.description.is_none() {
        metadata.description = generic_description
            .filter(|value| !value.is_empty())
            .or_else(|| {
                let mut candidates = document.select(&HEADING_AND_PARAGRAPH);
                if let Some(heading) = first_heading {
                    candidates.find(|tag| *tag == heading);
                    if let Some(description) = candidates
                        .find(|tag| tag.value().name() == "p")
                        .and_then(text)
                    {
                        return Some(description);
                    }
                }
                document
                    .select(&HEADING_AND_PARAGRAPH)
                    .find(|tag| tag.value().name() == "p")
                    .and_then(text)
            });
    }
    if metadata.image.is_none() {
        metadata.image = first_heading.and_then(|heading| {
            let element = heading
                .next_siblings()
                .filter_map(ElementRef::wrap)
                .find(|tag| tag.value().name() == "img" && tag.attr("src").is_some())?;
            let src = element.attr("src").filter(|src| !src.is_empty())?;
            url.join(src).ok().filter(web_url)
        });
    }
    metadata
}

pub(super) fn escaped_text(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

pub(super) fn youtube_title(url: Url, proxy: &str, user_agent: &str) -> Option<String> {
    let (page, body) = fetch(url, proxy, user_agent)?;
    let title: String = extract(&page, &body)
        .title?
        .trim()
        .chars()
        .take(1024)
        .collect();
    (!title.is_empty()).then(|| format!("YouTube - {title}"))
}

pub(super) struct VimeoPreview {
    pub title: Option<String>,
    pub thumbnail: Option<String>,
}

pub(super) fn vimeo_preview(
    url: Url,
    id: &str,
    proxy: &str,
    origin: &str,
    user_agent: &str,
    media: &VideoPreviewProxy,
) -> Option<VimeoPreview> {
    let href = attribute("href", url.as_str());
    let (page, body) = fetch(url, proxy, user_agent)?;
    let Metadata { title, image, .. } = extract(&page, &body);
    let title: Option<String> = title
        .map(|title| title.trim().chars().take(1024).collect::<String>())
        .filter(|title| !title.is_empty());
    let thumbnail = image
        .and_then(|image| media.source(image.as_str(), origin).ok())
        .map(|source| {
            let label = title.as_deref().map_or_else(String::new, |title| {
                format!(" {}", attribute("title", title))
            });
            format!(
                r#"<div class="vimeo-video message_inline_image"><a {} {href}{label}><img {}></a></div>"#,
                attribute("data-id", id),
                attribute("src", &source),
            )
        });
    Some(VimeoPreview {
        title: title.map(|title| format!("Vimeo - {title}")),
        thumbnail,
    })
}

pub(super) fn card(
    url: Url,
    proxy: &str,
    origin: &str,
    user_agent: &str,
    media: &VideoPreviewProxy,
    text_override: Option<(&str, &str)>,
) -> Option<String> {
    let href = attribute("href", url.as_str());
    let (page, body) = fetch(url, proxy, user_agent)?;
    let Metadata {
        title,
        description,
        image,
    } = extract(&page, &body);
    let (title, description) = match text_override {
        Some((title, description)) => (Some(title.to_owned()), Some(description.to_owned())),
        None => (title, description),
    };
    let source = media.source(image?.as_str(), origin).ok()?;
    let css = source
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\a ");
    let style = attribute("style", &format!(r#"background-image: url("{css}")"#));
    let title = title
        .filter(|value| !value.is_empty())
        .map_or_else(String::new, |title| {
            let value: String = title.chars().take(1024).collect();
            format!(
                r#"<div class="message_embed_title"><a {href} {}>{}</a></div>"#,
                attribute("title", &value),
                escaped_text(&value)
            )
        });
    let description =
        description
            .filter(|value| !value.is_empty())
            .map_or_else(String::new, |description| {
                let value: String = description.chars().take(4096).collect();
                format!(
                    r#"<div class="message_embed_description">{}</div>"#,
                    escaped_text(&value)
                )
            });
    Some(format!(
        r#"<div class="message_embed"><a class="message_embed_image" {href} {style}></a><div class="data-container">{title}{description}</div></div>"#
    ))
}
