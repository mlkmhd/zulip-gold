//! Automatic links on ordinary scheduled-message text. This runs before
//! emoji conversion, but never sees code or explicit Markdown link targets.
use std::collections::BTreeSet;
use std::sync::LazyLock;

use crate::markdown_autolinks::{Matcher, Spec};
use crate::markdown_links::{self, Policy};

use super::{Emoji, MAX_UPLOADS, document_extension, word_char};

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
    raw: &str,
    realm_url: Option<&str>,
) -> Option<()> {
    // Limit the accepted grammar to characters with unambiguous HTML
    // serialization. In particular, leave entity and escape handling to
    // the full renderer.
    if !raw
        .chars()
        .all(|c| word_char(c) || "._-/:?=+%&@#(),".contains(c))
    {
        return None;
    }
    let href = markdown_links::sanitize(raw, &POLICY).ok()??;
    let parts = markdown_links::split(&href).ok()?;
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
    let mut target = href.as_str();
    if !matches!(parts.scheme.as_str(), "mailto" | "bitcoin") {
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
            let path = crate::markdown_upload::local_upload_path(&href, Some(host))?;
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
    html.push_str("<a href=\"");
    html.push_str(&target.replace('&', "&amp;"));
    html.push_str("\">");
    html.push_str(&raw.replace('&', "&amp;"));
    html.push_str("</a>");
    Some(())
}

pub(super) fn text(
    emoji: &Emoji<'_>,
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
            emoji.text(html, &input[..range.start], at_start, false)?;
            anchor(html, uploads, &input[range.clone()], realm_url)?;
            at_start = false;
            input = &input[range.end..];
        }
    }
    emoji.text(html, input, at_start, at_end)
}
