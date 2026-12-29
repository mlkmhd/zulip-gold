//! Links in scheduled messages. Labels remain atomic, so they bypass
//! automatic linking, emphasis and emoji conversion.
use std::collections::BTreeSet;
use std::sync::LazyLock;

use crate::markdown_autolinks::default_matcher;
use crate::markdown_links::{self, Policy};

use super::{
    Inline, document_extension, external_image_link, external_video_link, video_path, word_char,
};

static POLICY: LazyLock<Policy> = LazyLock::new(|| Policy {
    allowed_schemes: [
        "http",
        "https",
        "mailto",
        "bitcoin",
        "hansoft",
        "obsidian",
        "zotero",
        "asanadesktop",
    ]
    .map(str::to_owned)
    .into(),
    netloc_schemes: vec!["http".into(), "https".into()],
    enable_file_links: false,
    realm_url: None,
});

fn safe_suffix(path: &str) -> bool {
    path.rsplit('/')
        .next()
        .unwrap_or_default()
        .rsplit_once('.')
        .is_none_or(|(_, extension)| document_extension(extension))
}

fn anchor(
    html: &mut String,
    uploads: &mut BTreeSet<String>,
    href: &str,
    label: &str,
    title: Option<&str>,
    realm_url: Option<&str>,
) -> Option<()> {
    // Limit the accepted grammar to characters with unambiguous HTML
    // serialization. In particular, leave entity and escape handling to
    // the full renderer.
    if !href
        .chars()
        .all(|c| word_char(c) || "._-/:?=+%&@#(),".contains(c))
    {
        return None;
    }
    let parts = markdown_links::split(href).ok()?;
    let dropbox = crate::http::scheduled_previews::dropbox_media(href);
    let dropbox_inline = matches!(
        dropbox,
        Some(crate::http::scheduled_previews::DropboxMedia::Inline { .. })
    );
    // The preview processor guesses video types from the entire URL,
    // but checks image extensions on the path alone.
    if parts.scheme == "mailto" {
        // Even a mail address ending in an image extension can trigger
        // a preview. Confine these to conventional email domains.
        let tld = parts.path.rsplit_once('.')?.1;
        if !matches!(tld, "test" | "example")
            && !include_str!("tlds.txt")
                .split_ascii_whitespace()
                .any(|name| tld.eq_ignore_ascii_case(name))
        {
            return None;
        }
    } else if !(safe_suffix(parts.path)
        || (!label.is_empty()
            && label != href
            && ((video_path(parts.path) && external_video_link(href))
                || external_image_link(href)
                || dropbox_inline)))
        || !safe_suffix(parts.query)
        || !safe_suffix(parts.fragment)
        || (parts.path.is_empty()
            && parts.netloc.rsplit_once('.').is_some_and(|(_, ext)| {
                matches!(
                    ext.to_ascii_lowercase().as_str(),
                    "mp4" | "mov" | "qt" | "webm" | "mpg4" | "m4v"
                )
            }))
    {
        return None;
    }
    let mut target = href;
    if parts.scheme.is_empty() {
        if !parts.netloc.is_empty() || markdown_links::attachment_path(href, None).ok()?.is_some() {
            return None;
        }
    } else if !matches!(parts.scheme.as_str(), "mailto" | "bitcoin") {
        if parts.netloc.is_empty() || parts.netloc.contains('@') {
            return None;
        }
        let host = parts.netloc.split(':').next()?.to_ascii_lowercase();
        if host.ends_with("dropbox.com") && dropbox.is_none() {
            return None;
        }
        if parts.path.starts_with("/user_uploads/") {
            // Require a known realm and the same path grammar as explicit
            // document links.
            let origin = realm_url?;
            let host = origin.split_once("://")?.1;
            let path = crate::markdown_upload::local_upload_path(href, Some(host))?;
            if !document_extension(path.rsplit_once('.')?.1) || !super::valid_escapes(path) {
                return None;
            }
            uploads.insert(path.to_owned());
        }
        if (parts.path.starts_with("/user_uploads/")
            || (parts.path == "/" && !parts.fragment.is_empty()))
            && let Some(local) = href
                .strip_prefix(realm_url?)
                .and_then(|s| s.strip_prefix('/'))
            && (local.starts_with("user_uploads/") || local.starts_with('#'))
        {
            target = local;
        }
    }
    html.push_str("<a ");
    html.push_str(&super::attribute("href", target));
    if let Some(title) = title {
        html.push(' ');
        html.push_str(&super::attribute("title", title));
    }
    html.push('>');
    html.push_str(&label.replace('&', "&amp;"));
    html.push_str("</a>");
    Some(())
}

// The web composer encodes punctuation in both fields as decimal
// character references. Preserve those references without interpreting
// the label as inline Markdown or accepting raw HTML.
fn reply_label(html: &mut String, text: &str) -> Option<()> {
    for (index, part) in text.split('&').enumerate() {
        if index != 0 {
            if let Some((number, _)) = part.strip_prefix('#').and_then(|s| s.split_once(';'))
                && !number.is_empty()
                && number.bytes().all(|d| d.is_ascii_digit())
            {
                html.push('&');
            } else if part.contains(';') {
                return None;
            } else {
                html.push_str("&amp;");
            }
        }
        html.push_str(part);
    }
    Some(())
}

fn reply(html: &mut String, link: &markdown_links::Link) -> Option<()> {
    // prepare() has checked the local conversation prefix and message ID.
    if !link
        .href
        .chars()
        .all(|c| word_char(c) || "#._~-/,%".contains(c))
    {
        return None;
    }
    html.push_str(r#"<a class="message-reply-link" "#);
    html.push_str(&super::attribute("href", &link.href));
    html.push('>');
    if let Some((sender, excerpt)) = &link.reply_parts {
        html.push_str(r#"<strong class="message-reply-sender" dir="auto">"#);
        reply_label(html, sender)?;
        html.push_str(r#"</strong><span class="message-reply-excerpt" dir="auto">"#);
        reply_label(html, excerpt)?;
        html.push_str("</span>");
    } else {
        reply_label(html, &link.text)?;
    }
    html.push_str("</a>");
    Some(())
}

fn channel_topic_caption(link: &markdown_links::Link) -> bool {
    link.title.is_none()
        && link.text.starts_with('#')
        && link.text.contains(" > ")
        && link.href.starts_with("#narrow/channel/")
        && link.href.contains("/topic/")
        && link
            .href
            .rsplit_once("/with/")
            .is_some_and(|(_, id)| !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit()))
}

pub(super) fn named<'a>(
    html: &mut String,
    uploads: &mut BTreeSet<String>,
    token: &'a str,
    realm_url: Option<&str>,
) -> Option<&'a str> {
    let mut link = markdown_links::prepare(token, 0, None, &POLICY).ok()??;
    // Django rewrites absolute links to this realm before testing for a reply.
    if link.title.as_deref() == Some("zulip-message-reply")
        && let Some(origin) = realm_url
        && link.href.starts_with(origin)
    {
        let policy = Policy {
            realm_url: Some(origin.to_owned()),
            ..POLICY.clone()
        };
        link = markdown_links::prepare(token, 0, None, &policy).ok()??;
    }
    let consumed = &token[..link.end];
    let topic_caption = channel_topic_caption(&link);
    // Keep the stricter upload grammar in document(). Escapes and nested
    // markup can depend on earlier inline processors.
    let literal = |s: &str| {
        s.chars()
            .all(|c| super::text_char(c) || " ._*/:+?!&=@#(),-%".contains(c))
    };
    // sanitize() can turn a scheme-relative URL into a plain HTTP URL.
    // Leave those ambiguous destinations to the full renderer.
    if consumed.split_once("](")?.1.trim_start().starts_with("//")
        || consumed.contains("user_uploads/")
        || consumed.contains(['\\', '<', '\x60'])
        || (!topic_caption && consumed.contains('>'))
        || ["***", "@*", "@_*", "#*", "#_*"]
            .iter()
            .any(|&marker| consumed.contains(marker))
    {
        return None;
    }
    if link.reply {
        reply(html, &link)?;
        return Some(&token[link.end..]);
    }
    if topic_caption {
        html.push_str("<a ");
        html.push_str(&super::attribute("href", &link.href));
        html.push('>');
        super::plain(html, &link.text)?;
        html.push_str("</a>");
        return Some(&token[link.end..]);
    }
    if !literal(&link.text)
        || link
            .title
            .as_deref()
            .is_some_and(|s| s.is_empty() || !literal(s) || s == "zulip-message-reply")
        || (link.text == link.href && link.href.contains("/#"))
    {
        return None;
    }
    anchor(
        html,
        uploads,
        &link.href,
        &link.text,
        link.title.as_deref(),
        realm_url,
    )?;
    Some(&token[link.end..])
}

pub(super) fn custom(html: &mut String, target: &str, label: &str) -> Option<()> {
    let href = markdown_links::sanitize(target, &POLICY).ok()??;
    // No origin means anchor() must decline any potential upload.
    anchor(html, &mut BTreeSet::new(), &href, label, None, None)
}

pub(super) fn text(
    context: &Inline<'_>,
    html: &mut String,
    uploads: &mut BTreeSet<String>,
    mut input: &str,
    realm_url: Option<&str>,
    mut at_start: bool,
    at_end: bool,
) -> Option<()> {
    if input.contains("://")
        || input.contains("bitcoin:")
        || input.contains('@')
        || input
            .as_bytes()
            .windows(2)
            .any(|p| p[0] == b'.' && p[1] != b' ')
    {
        let matcher = default_matcher()?;
        let mut budget = 32 * input.len();
        while let Some(range) = matcher.find(input, &mut budget)? {
            // Adjacent Markdown tokens can become part of the URL when
            // Python-Markdown stashes an element before running AutoLink.
            if (!at_start && !input[..range.start].contains(' '))
                || (!at_end && !input[range.end..].contains(' '))
            {
                return None;
            }
            let raw = &input[range.clone()];
            let href = markdown_links::sanitize(raw, &POLICY).ok()??;
            let before = &input[..range.start];
            let bracketed_mailbox = before
                .strip_suffix('<')
                .filter(|_| href.starts_with("mailto:") && input[range.end..].starts_with('>'));
            context.rules.text(
                context.emoji,
                html,
                bracketed_mailbox.unwrap_or(before),
                at_start,
                false,
            )?;
            if bracketed_mailbox.is_some() {
                html.push_str("&lt;");
            }
            anchor(html, uploads, &href, raw, None, realm_url)?;
            at_start = false;
            input = &input[range.end..];
        }
    }
    context
        .rules
        .text(context.emoji, html, input, at_start, at_end)
}
