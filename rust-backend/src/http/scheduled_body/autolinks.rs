//! Links in scheduled messages. Labels remain atomic, so they bypass
//! automatic linking, emphasis and emoji conversion.
use std::collections::BTreeSet;
use std::sync::LazyLock;

use crate::markdown_autolinks::{Matcher, Spec};
use crate::markdown_links::{self, Policy};

use super::{Inline, MAX_UPLOADS, document_extension, word_char};

// The reference matcher sorts by descending TLD length. Verify this snapshot
// against the pinned tlds package in tests/check_autolink_parity.py.
static LINKS: LazyLock<Option<Matcher>> = LazyLock::new(|| {
    Matcher::new(&Spec {
        tlds: include_str!("tlds.txt")
            .split_ascii_whitespace()
            .map(str::to_owned)
            .collect(),
        schemes: ["https?", "hansoft", "obsidian", "zotero", "asanadesktop"]
            .map(str::to_owned)
            .into(),
        enable_file_links: false,
    })
});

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
    } else if !safe_suffix(parts.path)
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
        if host.ends_with("dropbox.com")
            || host.ends_with("youtube.com")
            || host.ends_with("youtube-nocookie.com")
            || host == "youtu.be"
        {
            return None;
        }
        if parts.path.starts_with("/user_uploads/") {
            // Require a known realm and the same path grammar as explicit
            // document links, including the attachment lookup limit.
            let origin = realm_url?;
            let host = origin.split_once("://")?.1;
            let path = crate::markdown_upload::local_upload_path(href, Some(host))?;
            if !document_extension(path.rsplit_once('.')?.1) || !super::valid_escapes(path) {
                return None;
            }
            uploads.insert(path.to_owned());
            if uploads.len() > MAX_UPLOADS {
                return None;
            }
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

pub(super) fn named<'a>(
    html: &mut String,
    uploads: &mut BTreeSet<String>,
    token: &'a str,
    realm_url: Option<&str>,
) -> Option<&'a str> {
    let link = markdown_links::prepare(token, 0, None, &POLICY).ok()??;
    let consumed = &token[..link.end];
    // Keep the stricter upload grammar in document(). Escapes, nested
    // markup and reply links require Django's earlier inline processors.
    let literal = |s: &str| {
        s.chars()
            .all(|c| super::text_char(c) || " ._*/:+?!&=@#(),-%".contains(c))
    };
    // sanitize() can turn a scheme-relative URL into a plain HTTP URL.
    // Leave those ambiguous destinations to the full renderer.
    if consumed.split_once("](")?.1.trim_start().starts_with("//")
        || consumed.contains("user_uploads/")
        || consumed.contains(['\\', '<', '>', '\x60'])
        || ["***", "@*", "@_*", "#*", "#_*"]
            .iter()
            .any(|&marker| consumed.contains(marker))
        || link.reply
        || !literal(&link.text)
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
        let matcher = LINKS.as_ref()?;
        let mut budget = 32 * input.len();
        while let Some(range) = matcher.find(input, &mut budget)? {
            // Adjacent Markdown tokens can become part of the URL when
            // Python-Markdown stashes an element before running AutoLink.
            if (!at_start && !input[..range.start].contains(' '))
                || (!at_end && !input[range.end..].contains(' '))
            {
                return None;
            }
            context
                .rules
                .text(context.emoji, html, &input[..range.start], at_start, false)?;
            let raw = &input[range.clone()];
            let href = markdown_links::sanitize(raw, &POLICY).ok()??;
            anchor(html, uploads, &href, raw, None, realm_url)?;
            at_start = false;
            input = &input[range.end..];
        }
    }
    context
        .rules
        .text(context.emoji, html, input, at_start, at_end)
}
