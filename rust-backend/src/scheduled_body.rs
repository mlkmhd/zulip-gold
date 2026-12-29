use std::collections::BTreeSet;

use self::list::{List, list_kind};
use super::{scheduled_emoji::Emoji, scheduled_mentions::Mentions};
use crate::{
    draft_text::MESSAGE_TRUNCATION_SUFFIX,
    markdown_blockquotes::{split_quote, strip_quote_marker},
    markdown_code::{escape_code, find_inline_code},
    markdown_code_blocks::plan_code_block,
    markdown_emphasis::find_emphasis,
    markdown_fences::{FenceHeader, parse_fence_line},
    markdown_headings::parse_heading,
    markdown_horizontal_rules::parse_horizontal_rule,
    markdown_lists::separator_positions,
    markdown_native_inline::inline_entity_length,
    markdown_preview_urls::{dropbox_plan, web_url},
    markdown_tables::{check_table, plan_table},
    markdown_timestamp::{self, Rendered},
    markdown_upload::local_upload_path,
    markdown_whitespace::{normalize_joined_whitespace, normalized_lines},
};

mod autolinks;
mod diff_code;
mod json_code;
mod linkifiers;
mod list;
pub(super) use linkifiers::Linkifiers;
#[cfg(feature = "http")]
pub(super) use linkifiers::supports_linkifier;

const MAX_NESTING: usize = 16;

#[cfg(feature = "database-admin")]
pub struct ArchiveRenderedText {
    pub html: String,
    pub has_link: bool,
}

#[cfg(feature = "database-admin")]
#[derive(Clone, Copy, Default)]
pub enum ArchiveWebLinks {
    #[default]
    CardPreviews,
    ImagePreviews,
    NoPreviews,
}

#[cfg(feature = "database-admin")]
#[derive(Clone, Copy, Default)]
pub struct ArchiveMessageOptions<'a> {
    pub code_language: &'a str,
    pub allow_builtin_emoji: bool,
    pub mentions: Option<&'a crate::ArchiveMentions>,
    pub web_links: ArchiveWebLinks,
    pub local_uploads: Option<&'a BTreeSet<&'a str>>,
    pub local_text_uploads: Option<&'a BTreeSet<&'a str>>,
    pub emoticon_translation: Option<bool>,
}

#[cfg(feature = "database-admin")]
fn archive_upload_is_supported(path: &str, options: ArchiveMessageOptions<'_>) -> bool {
    (matches!(options.web_links, ArchiveWebLinks::NoPreviews)
        && options
            .local_uploads
            .is_some_and(|uploads| uploads.contains(path)))
        || (!video_path(path)
            && options
                .local_text_uploads
                .is_some_and(|uploads| uploads.contains(path)))
}

#[cfg(feature = "database-admin")]
fn archive_link_is_supported(element: &str, options: ArchiveMessageOptions<'_>) -> bool {
    let Some((href, _)) = element
        .strip_prefix("href=\"")
        .and_then(|rest| rest.split_once('"'))
    else {
        return false;
    };
    if href.starts_with("mailto:") || href.starts_with("bitcoin:") {
        return true;
    }
    if href.starts_with("/user_uploads/") {
        return local_upload_path(href, None)
            .is_some_and(|path| archive_upload_is_supported(path, options));
    }
    if matches!(options.web_links, ArchiveWebLinks::CardPreviews) {
        return false;
    }
    let href = href.replace("&amp;", "&");
    let Ok(url) = url::Url::parse(&href) else {
        return false;
    };
    if !web_url(&url) || url.path().starts_with("/user_uploads/") {
        return false;
    }
    if matches!(options.web_links, ArchiveWebLinks::NoPreviews) {
        return true;
    }

    // Match the media types that receive inline previews even when
    // organization website previews are disabled.
    let Ok(parts) = crate::markdown_links::split(&href) else {
        return false;
    };
    !image_path(parts.path)
        && !video_path(&href)
        && dropbox_plan(&href).is_ok_and(|plan| plan.is_none())
        && crate::markdown_preview_urls::youtube_id(&href).is_ok_and(|id| id.is_none())
}

#[cfg(feature = "database-admin")]
fn archive_plain_prose(content: &str) -> Option<ArchiveRenderedText> {
    // Periods and dollar amounts can occur in prose without introducing
    // automatic links or math. Leave other Markdown to the normal renderer.
    if !content.contains(['.', '$'])
        || !content.starts_with(char::is_alphabetic)
        || content.ends_with(' ')
        || !content.chars().all(|ch| {
            ch.is_alphanumeric()
                || matches!(ch, ' ' | ',' | '!' | '?' | ';' | '.' | '$' | '،' | '؟')
        })
        || content
            .split('$')
            .skip(1)
            .any(|amount| !amount.starts_with(|ch: char| ch.is_ascii_digit()))
        || crate::markdown_autolinks::default_matcher()?
            .find(content, &mut (8 * 1024 * 1024))?
            .is_some()
    {
        return None;
    }
    Some(ArchiveRenderedText {
        html: format!("<p>{content}</p>"),
        has_link: false,
    })
}

#[cfg(feature = "database-admin")]
fn archive_literal_uri(content: &str) -> Option<ArchiveRenderedText> {
    let token = content
        .strip_prefix('<')
        .and_then(|rest| rest.strip_suffix('>'))
        .unwrap_or(content);
    let (scheme, address) = token.split_once(':')?;

    // File links can be enabled by the destination. Other single URI-like
    // tokens can remain plain text once the autolinker rules out a match.
    if !scheme.starts_with(|character: char| character.is_ascii_alphabetic())
        || scheme.eq_ignore_ascii_case("file")
        || !scheme
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"+.-".contains(&byte))
        || address.is_empty()
        || !address
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"/.-".contains(&byte))
        || crate::markdown_autolinks::default_matcher()?
            .find(content, &mut (8 * 1024 * 1024))?
            .is_some()
    {
        return None;
    }

    Some(ArchiveRenderedText {
        html: format!("<p>{}</p>", escape_code(content)),
        has_link: false,
    })
}

#[cfg(feature = "database-admin")]
pub fn render_archive_text(
    content: &str,
    options: ArchiveMessageOptions<'_>,
) -> Option<ArchiveRenderedText> {
    // A missing archive renderer context cannot be used to resolve channel links.
    if content.contains("#**") {
        return None;
    }
    let empty_mentions = Mentions::default();
    let mentions = options.mentions.map_or(&empty_mentions, |data| &data.0);
    let Some(body) = Body::render_with_rules(
        content.to_owned(),
        None,
        &Emoji::for_archive(
            content,
            options.allow_builtin_emoji,
            options.emoticon_translation,
        )?,
        options.code_language,
        mentions,
        &Linkifiers::default(),
    ) else {
        return archive_plain_prose(content).or_else(|| archive_literal_uri(content));
    };
    // Media previews use the destination realm and sender configuration.
    let mut links = body.html.split("<a ").skip(1).peekable();
    let has_link = links.peek().is_some();
    if body
        .uploads
        .iter()
        .any(|path| !archive_upload_is_supported(path, options))
        || links.any(|element| !archive_link_is_supported(element, options))
        || body.html.contains("<img ")
        || body.html.split("<span ").skip(1).any(|element| {
            !element.split_once('>').is_some_and(|(attributes, _)| {
                (attributes.starts_with("aria-label=\"")
                    && attributes.contains(" class=\"emoji emoji-"))
                    || (options.mentions.is_some()
                        && attributes
                            .strip_prefix("class=\"user-mention")
                            .is_some_and(|class| class.starts_with(['"', ' '])))
            })
        })
    {
        return None;
    }
    Some(ArchiveRenderedText {
        html: body.html,
        has_link,
    })
}

// Python-Markdown emits only the attribute name when the escaped value
// equals the name. These labels and URLs contain no stashed entities.
pub(super) fn attribute(name: &str, value: &str) -> String {
    if name == value {
        return name.to_owned();
    }
    let escaped = escape_code(value).replace('"', "&quot;");
    format!(r#"{name}="{escaped}""#)
}

#[cfg_attr(not(feature = "http"), allow(dead_code))]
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

fn word_char(ch: char) -> bool {
    ch.is_alphanumeric() || matches!(ch, '\u{200c}' | '\u{200d}')
}

// Allow additional punctuation and combining marks in text only.
// Text is handled after any potential emoji sequences are resolved.
static TEXT_CHAR: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(r"[\p{M}\p{P}\p{Sc}\p{Sm}]").expect("valid Unicode text categories")
});

fn text_char(ch: char) -> bool {
    word_char(ch) || (!ch.is_ascii() && TEXT_CHAR.is_match(ch.encode_utf8(&mut [0; 4])))
}

// Text left after auto-linking still needs HTML escaping. Preserve complete
// references in text using the same pattern as the native inline planner.
pub(super) fn plain(html: &mut String, mut input: &str) -> Option<()> {
    if let Some(rest) = input
        .strip_prefix('.')
        .filter(|rest| rest.starts_with(|ch: char| ch.is_ascii_alphabetic()))
    {
        // A leading period has no hostname label before it.
        html.push('.');
        input = rest;
    }
    while let Some(ch) = input.chars().next() {
        let tail = &input[ch.len_utf8()..];
        match ch {
            '&' => {
                if let Some(length) = inline_entity_length(input) {
                    html.push_str(&input[..length]);
                    input = &input[length..];
                    continue;
                }
                html.push_str("&amp;");
            }
            '>' => html.push_str("&gt;"),
            '-' | '#' | '%' | '+' | '=' | '/' | '^' | '_' | '@' | '{' | '}' | '|' => html.push(ch),
            '<' if tail.starts_with(' ') => html.push_str("&lt;"),
            '.' | ':' if tail.is_empty() || tail.starts_with(' ') => html.push(ch),
            ' ' | '\u{a0}' | ',' | '!' | '?' | '\'' | '"' | '(' | ')' | '،' | '؟' => {
                html.push(ch)
            }
            _ if text_char(ch) => html.push(ch),
            _ => return None,
        }
        input = tail;
    }
    Some(())
}

fn emphasis<'a>(emoji: &Emoji<'_>, html: &mut String, input: &'a str) -> Option<&'a str> {
    let (kind, open, close) = if input.starts_with("***") {
        ("strong,em", "<strong><em>", "</em></strong>")
    } else if input.starts_with("**") {
        ("strong", "<strong>", "</strong>")
    } else if input.starts_with('*') {
        ("em", "<em>", "</em>")
    } else {
        ("del", "<del>", "</del>")
    };
    let span = find_emphasis(input, kind)?;
    if !span.before.is_empty()
        // All supported linkifiers require an ASCII numeric ID. Other
        // patterns still check the recorded emphasis markers below.
        || span.text.contains('#')
        || (span.text.contains('-') && span.text.bytes().any(|b| b.is_ascii_digit()))
        || span.text.starts_with(' ')
        || span.text.ends_with(' ')
        || (!span.after.is_empty()
            && !span
                .after
                .starts_with([' ', ',', '.', '!', '?', ')', '،', '؟', ':']))
    {
        return None;
    }
    html.push_str(open);
    emoji.text(html, span.text, true, true)?;
    html.push_str(close);
    Some(span.after)
}

fn timestamp<'a>(html: &mut String, input: &'a str) -> Option<&'a str> {
    let (value, rest) = input.strip_prefix("<time:")?.split_once('>')?;
    // fromisoformat accepts arbitrary single-character separators.
    // Only copy unambiguous ISO tokens verbatim into the HTML body.
    if !value
        .bytes()
        .all(|c| c.is_ascii_digit() || b"-+.,: TWZt".contains(&c))
    {
        return None;
    }
    match markdown_timestamp::render(value)? {
        Rendered::Valid(utc) => {
            html.push_str(&format!(r#"<time datetime="{utc}">{value}</time>"#));
        }
        Rendered::Invalid => html.push_str(&format!("&lt;time:{value}&gt;")),
    }
    Some(rest)
}

struct Inline<'a> {
    emoji: &'a Emoji<'a>,
    mentions: &'a Mentions,
    rules: &'a Linkifiers<'a>,
}

fn inline(
    context: &Inline<'_>,
    html: &mut String,
    uploads: &mut BTreeSet<String>,
    markers: &mut Markers,
    mut line: &str,
    realm_url: Option<&str>,
) -> Option<()> {
    if line == MESSAGE_TRUNCATION_SUFFIX.trim_start() {
        html.push_str(line);
        return Some(());
    }
    let after_digits = line.trim_start_matches(char::is_numeric);
    // Inside a list these prefixes can start a nested block instead.
    if line.starts_with([' ', '>'])
        || line.starts_with("##")
        || line == "#"
        || line.starts_with("# ")
        || line.starts_with("- ")
        || line.starts_with("+ ")
        || (after_digits != line && after_digits.starts_with(". "))
    {
        return None;
    }
    // Consume a complete span at a time. Never feed code, URLs or the
    // generated HTML back through the inline parser.
    // Two asterisks can delimit emphasis even when part of keycaps.
    // Leave ambiguous pairs to Django's full inline pattern ordering.
    let keycap = line.contains("*️⃣") || line.contains("*⃣");
    if keycap && line.matches('*').nth(1).is_some() {
        return None;
    }
    let mut at_start = true;
    while let Some((start, _)) = line.char_indices().find(|&(i, c)| {
        matches!(c, '~' | '`' | '[')
            || (!keycap && c == '*')
            || (c == '<' && line[i..].starts_with("<time:"))
            || (c == '#' && line[i..].starts_with("#**"))
            || (c == '@' && (line[i..].starts_with("@*") || line[i..].starts_with("@_*")))
    }) {
        let (before, token) = line.split_at(start);
        if before.contains('\n') {
            return None;
        }
        markers.record(before);
        let explicit = token.starts_with('[') && before.ends_with('!');
        let before = if explicit {
            &before[..before.len() - 1]
        } else {
            before
        };
        autolinks::text(context, html, uploads, before, realm_url, at_start, false)?;
        if token.starts_with('#') {
            if !((at_start && before.is_empty())
                || before.ends_with([' ', '(', '\'', '"', '{', '/']))
            {
                return None;
            }
            line = context.mentions.channels.render(html, token)?;
            if line.starts_with("**") {
                markers.record("#");
            }
            at_start = false;
            continue;
        }
        if token.starts_with('@') {
            if !((at_start && before.is_empty()) || before.ends_with([' ', '(', '\'', '"'])) {
                return None;
            }
            line = context
                .mentions
                .render(html, token, markers.mention_effects())?;
            at_start = false;
            continue;
        }
        at_start = false;
        if token.starts_with("<time:") {
            // Timestamps are stashed before linkifiers see the text.
            line = timestamp(html, token)?;
            continue;
        }
        if token.starts_with('`') {
            let matched = find_inline_code(token, 0)?;
            let code = matched.code?;
            let delimiter = matched.delimiter?;
            if matched.start != 0
                || code.starts_with('`')
                || code.chars().any(|ch| ch != '\n' && ch.is_control())
            {
                return None;
            }
            html.push_str("<code>");
            html.push_str(&escape_code(code));
            html.push_str("</code>");
            line = &token[delimiter.len() * 2 + code.len()..];
            continue;
        }
        if !before.is_empty() && !before.ends_with([' ', '(']) {
            return None;
        }
        if token.starts_with('[') {
            let (link, after) = token.split_at(token.find(')')? + 1);
            if let Some((path, anchor)) = document(link, realm_url, explicit) {
                html.push_str(&anchor);
                uploads.insert(path.to_owned());
                line = after;
            } else if !explicit {
                line = autolinks::named(html, uploads, token, realm_url)?;
            } else {
                return None;
            }
        } else {
            line = emphasis(context.emoji, html, token)?;
        }
        markers.record(&token[..token.len() - line.len()]);
    }
    if line.contains('\n') {
        return None;
    }
    markers.record(line);
    autolinks::text(context, html, uploads, line, realm_url, at_start, true)
}

// Preserve encoded spaces and UTF-8 bytes literally. Django uses the
// URL path, without percent-decoding, as the attachment identifier.
fn valid_escapes(value: &str) -> bool {
    value.split('%').skip(1).all(|part| {
        part.get(..2).is_some_and(|pair| {
            pair == "20" || u8::from_str_radix(pair, 16).is_ok_and(|byte| byte >= 0x80)
        })
    })
}

fn document_extension(extension: &str) -> bool {
    matches!(
        extension.to_ascii_lowercase().as_str(),
        "txt"
            | "pdf"
            | "md"
            | "csv"
            | "tsv"
            | "json"
            | "zip"
            | "docx"
            | "xlsx"
            | "pptx"
            | "odt"
            | "ods"
            | "log"
            | "rs"
            | "py"
            | "js"
            | "ts"
            | "css"
            | "yaml"
            | "yml"
            | "toml"
            | "xml"
            | "sql"
    )
}

pub(super) fn video_path(path: &str) -> bool {
    // Python's mimetypes.guess_type removes one case-sensitive
    // encoding suffix before matching the type case-insensitively.
    // splitext ignores leading dots in the last path component.
    let path = path
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .trim_start_matches('.');
    let path = match path.rsplit_once('.') {
        Some((stem, "gz" | "Z" | "bz2" | "xz" | "br")) => stem,
        _ => path,
    };
    path.rsplit_once('.').is_some_and(|(_, ext)| {
        matches!(
            ext.to_ascii_lowercase().as_str(),
            "m4v" | "mov" | "mp4" | "mpg4" | "qt" | "webm"
        )
    })
}

pub(super) fn external_video_link(href: &str) -> bool {
    href.split_once("://")
        .filter(|(scheme, _)| matches!(*scheme, "http" | "https"))
        .and_then(|(_, host_and_path)| host_and_path.split_once('/'))
        .is_some_and(|(host, path)| !host.is_empty() && video_path(path))
}

pub(super) fn external_image_link(href: &str) -> bool {
    let Ok(parts) = crate::markdown_links::split(href) else {
        return false;
    };
    let host = parts.netloc.to_ascii_lowercase();
    parts.scheme == "https"
        && host
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-'))
        && host.rsplit_once('.').is_some_and(|(_, tld)| {
            !tld.is_empty() && tld.bytes().all(|byte| byte.is_ascii_alphabetic())
        })
        && (!(host == "github.com" || host.ends_with(".github.com"))
            || crate::markdown_preview_urls::github_image_url(href).is_ok_and(|url| url.is_some()))
        && (!(host == "linx.li"
            || host.ends_with(".linx.li")
            || host == "wikipedia.org"
            || host.ends_with(".wikipedia.org"))
            || crate::markdown_preview_urls::corrected_image_source(href)
                .is_ok_and(|url| url.is_some()))
        && !["dropbox.com", "pasteboard.co"].iter().any(|site| {
            host == *site
                || host
                    .strip_suffix(*site)
                    .is_some_and(|prefix| prefix.ends_with('.'))
        })
        && !parts.path.starts_with("/user_uploads/")
        && image_path(parts.path)
}

pub(super) fn image_path(path: &str) -> bool {
    path.rsplit_once('.').is_some_and(|(_, ext)| {
        matches!(
            ext.to_ascii_lowercase().as_str(),
            "bmp" | "gif" | "jpe" | "jpeg" | "jpg" | "png" | "webp"
        )
    })
}

fn document<'a>(
    content: &'a str,
    realm_url: Option<&str>,
    explicit: bool,
) -> Option<(&'a str, String)> {
    let (label, url) = content
        .strip_prefix('[')?
        .strip_suffix(')')?
        .split_once("](")?;
    // The local path extractor also accepts bare user_uploads/ links,
    // but sanitize_url treats that spelling as an external hostname.
    if url.starts_with("user_uploads/") {
        return None;
    }
    let host = realm_url.and_then(|origin| origin.split_once("://").map(|(_, host)| host));
    let path = local_upload_path(url, host)?;
    let extension = path.rsplit_once('.').map_or("", |(_, ext)| ext);
    // For root-relative uploads Django checks ImageAttachment instead
    // of guessing from the extension. The writer loads those rows before
    // accepting the body. Absolute links have different preview rules.
    let image = url.starts_with("/user_uploads/")
        && path.contains('/')
        && matches!(
            extension.to_ascii_lowercase().as_str(),
            "bmp" | "gif" | "jpe" | "jpeg" | "jpg" | "png" | "webp"
        );
    // For uploaded media, only accept paths covered by the raw
    // attachment scanner. MIME metadata decides explicit audio embeds.
    let scanned = url.starts_with("/user_uploads/")
        && path
            .split_once('/')
            .is_some_and(|(id, _)| !id.is_empty() && id.bytes().all(|c| c.is_ascii_digit()))
        && path
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '/' | '.' | '_' | '-'));
    // URL syntax and previews outside this set need the full renderer.
    if !valid_escapes(url)
        || !path
            .chars()
            .all(|c| word_char(c) || matches!(c, '/' | '_' | '.' | '-' | '~' | '%'))
        || !(image || scanned || document_extension(extension))
        || (!explicit && label.is_empty())
        || label.trim() != label
        || !label
            .chars()
            .all(|c| word_char(c) || matches!(c, ' ' | '.' | '-'))
    {
        return None;
    }
    // Keep the query and fragment in the anchor, but never in the
    // database lookup. Empty delimiters are normalized by sanitize_url.
    if let Some(start) = url.find(['?', '#']) {
        let suffix = &url[start..];
        // The video preview check guesses the MIME type from the full
        // URL, so even a query ending in .mp4 can trigger a preview.
        if let Some((_, extension)) = suffix.rsplit_once('.')
            && !scanned
            && !document_extension(extension)
        {
            return None;
        }
        if suffix.ends_with(['?', '#'])
            || suffix.contains("?#")
            || !suffix.chars().all(|c| {
                word_char(c)
                    || matches!(c, '?' | '#' | '=' | '&' | '_' | '.' | '-' | '~' | '%' | '+')
            })
        {
            return None;
        }
    }
    // The preview pass replaces these tags using realm-scoped metadata.
    // Keep the entire href for matching preview metadata. A query or
    // fragment still identifies the same attachment via the bare path.
    if explicit {
        url.strip_prefix("/user_uploads/")?;
        let url = url.replace('&', "&amp;");
        return Some((
            path,
            format!(r#"<zulip-media href="{url}">{label}</zulip-media>"#),
        ));
    }
    // Matching the host is enough to claim a file. Only a matching
    // scheme *and* host result in a relative href.
    let href = realm_url
        .and_then(|origin| url.strip_prefix(origin))
        .and_then(|rest| rest.strip_prefix('/'))
        .unwrap_or(url);
    let href = href.replace('&', "&amp;");
    Some((path, format!("<a href=\"{href}\">{label}</a>")))
}

pub(super) struct Body {
    #[cfg(any(feature = "http", test))]
    pub content: String,
    pub html: String,
    pub uploads: BTreeSet<String>,
    #[cfg(feature = "http")]
    pub website_previews: Option<Box<[String]>>,
    // The final indented code block regains its trailing newline when
    // an automatic preview is appended to the root.
    #[cfg(feature = "http")]
    pub ends_in_indented_code: bool,
    // Block markers disappear before Django applies inline linkifiers.
    markers: Markers,
}

#[derive(Default)]
struct Markers {
    mentions: Option<Box<super::scheduled_mentions::NotificationEffects>>,
    hash: bool,
    dash: bool,
}

impl Markers {
    fn mention_effects(&mut self) -> &mut super::scheduled_mentions::NotificationEffects {
        self.mentions.get_or_insert_with(Box::default)
    }

    fn record(&mut self, line: &str) {
        self.hash |= line.contains('#');
        self.dash |= line.contains('-');
    }
}

// Do not interpret realm RE2 patterns with a different regex engine.
// For a mandatory literal prefix, a missing punctuation mark proves
// there can be no match. Neither inline placeholders nor our escapes
// introduce these marks. An alternation could bypass the whole prefix.
fn excludes_linkifier(pattern: &str, markers: &Markers) -> bool {
    if pattern.contains('|') {
        return false;
    }
    let mut prefix = pattern
        .bytes()
        .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, b'#' | b'-' | b'_'))
        .count();
    // A quantifier may make the final literal optional.
    if matches!(pattern.as_bytes().get(prefix), Some(b'?' | b'*' | b'{')) {
        prefix = prefix.saturating_sub(1);
    }
    let required = &pattern[..prefix];
    (required.contains('#') && !markers.hash) || (required.contains('-') && !markers.dash)
}

// Django separates hanging lists before expanding tabs and normalizing CRLF.
fn separate_lists(content: &str) -> Option<std::borrow::Cow<'_, str>> {
    if !content.contains('\n') || !content.contains(['*', '-', '+', '.']) {
        return Some(content.into());
    }
    let lines: Vec<_> = content.split('\n').collect();
    let positions = separator_positions(&lines)?;
    if positions.is_empty() {
        return Some(content.into());
    }
    let mut breaks = positions.into_iter().peekable();
    let mut result = String::with_capacity(content.len() + breaks.len());
    for (i, line) in lines.into_iter().enumerate() {
        if i > 0 {
            result.push('\n');
        }
        if breaks.next_if_eq(&i).is_some() {
            result.push('\n');
        }
        result.push_str(line);
    }
    Some(result.into())
}

// Python-Markdown trims trailing whitespace separately on each block
// and joins consecutive indented blocks before syntax highlighting.
fn indented_code(html: &mut String, lines: &[&str]) -> Option<()> {
    let first = &lines[0][4..];
    if first.trim().is_empty()
        || first.starts_with('\u{feff}')
        || first.starts_with("::")
        || first.starts_with("#!")
    {
        return None;
    }
    let block = lines.join("\n");
    if !html.is_empty() {
        html.push('\n');
    }
    html.push_str("<div class=\"codehilite\"><pre><span></span><code>");
    for (i, part) in block.trim_end_matches('\n').split("\n\n").enumerate() {
        if i > 0 {
            html.push('\n');
        }
        let part = if let Some(rest) = part.strip_prefix('\n') {
            html.push('\n');
            rest
        } else {
            part
        };
        let (code, rest) = plan_code_block(part, 4, false, None);
        if !rest.is_empty() {
            return None;
        }
        html.push_str(&code);
    }
    html.truncate(html.trim_end_matches('\n').len());
    html.push_str("\n</code></pre></div>");
    Some(())
}

// The whitespace normalizer strips STX from the input before expansion.
// These internal placeholders stand for HTML stashed by the fence preprocessor.
const SPOILER_START: &str = "\x02start";
const SPOILER_BODY: &str = "\x02body";
const SPOILER_END: &str = "\x02end";
const FENCED_CODE: &str = "\x02code:";
const QUOTED_TRAILING_CODE: &str = "\x02quoted-trailing-code:";

fn expand_markdown_fences<'a>(
    mut lines: impl Iterator<Item = &'a str>,
    default_language: &str,
    code_blocks: &mut Vec<String>,
) -> Option<Vec<std::borrow::Cow<'a, str>>> {
    let mut output = Vec::new();
    while let Some(line) = lines.next() {
        if let Some(header) = parse_fence_line(line) {
            output.extend(expand_fence(
                &mut lines,
                header,
                default_language,
                code_blocks,
                0,
            )?);
        } else {
            output.push(line.into());
        }
    }
    Some(output)
}

fn expand_fence<'a>(
    lines: &mut impl Iterator<Item = &'a str>,
    header: FenceHeader<'a>,
    default_language: &str,
    code_blocks: &mut Vec<String>,
    depth: usize,
) -> Option<Vec<std::borrow::Cow<'a, str>>> {
    use std::borrow::Cow::{self, Borrowed, Owned};

    if depth >= MAX_NESTING {
        return None;
    }
    let language = header.language.unwrap_or(default_language);
    let quote = language.eq_ignore_ascii_case("quote") || language.eq_ignore_ascii_case("quoted");
    let spoiler = language.eq_ignore_ascii_case("spoiler");
    // Quote handlers inherit the realm language. Spoiler handlers do not.
    let child_language = if quote { default_language } else { "" };
    let mut body: Vec<Cow<'a, str>> = Vec::new();
    let mut closed = false;
    while let Some(line) = lines.next() {
        if line.trim_end_matches(crate::draft_text::is_python_whitespace) == header.fence {
            closed = true;
            break;
        }
        if (quote || spoiler)
            && let Some(nested) = parse_fence_line(line)
        {
            body.extend(expand_fence(
                lines,
                nested,
                child_language,
                code_blocks,
                depth + 1,
            )?);
        } else {
            body.push(Borrowed(line));
        }
    }
    if body.is_empty() && closed {
        return Some(Vec::new());
    }
    let mut output = vec![Borrowed("")];
    if quote {
        if body.is_empty() {
            return None;
        }
        // A fenced code block introduces a trailing blank before the quote
        // closes. Python-Markdown keeps that ending as an empty break in
        // the paragraph around its stashed code element.
        if let [.., code, blank] = body.as_mut_slice()
            && blank.is_empty()
            && let Some(index) = code.strip_prefix(FENCED_CODE)
        {
            *code = Owned(format!("{QUOTED_TRAILING_CODE}{index}"));
            body.pop();
        }
        output.extend(body.iter().map(|line| Owned(format!("> {line}"))));
    } else if spoiler {
        output.extend([Borrowed(SPOILER_START), Borrowed("")]);
        if let Some(title) = header.header {
            output.extend([Borrowed(title), Borrowed("")]);
        }
        output.extend([Borrowed(SPOILER_BODY), Borrowed("")]);
        output.extend(body);
        output.extend([Borrowed(""), Borrowed(SPOILER_END)]);
    } else {
        output.push(Owned(format!("{FENCED_CODE}{}", code_blocks.len())));
        code_blocks.push(render_fenced_code(&body, language)?);
    }
    output.push(Borrowed(""));
    Some(output)
}

fn render_fenced_code(code: &[std::borrow::Cow<'_, str>], language: &str) -> Option<String> {
    let source = code
        .iter()
        .map(|line| line.trim_end_matches(crate::draft_text::is_python_whitespace))
        .collect::<Vec<_>>()
        .join("\n");
    let source = source.trim_matches('\n');
    if source.starts_with('\u{feff}') || source.starts_with("::") || source.starts_with("#!") {
        return None;
    }
    if language.eq_ignore_ascii_case("json") || language.eq_ignore_ascii_case("json-object") {
        return json_code::highlight(source);
    }
    if language.eq_ignore_ascii_case("diff") || language.eq_ignore_ascii_case("udiff") {
        return diff_code::highlight(source);
    }
    let open = match language {
        "" => "<div class=\"codehilite\">",
        "text" => "<div class=\"codehilite\" data-code-language=\"Text only\">",
        "plain" => "<div class=\"codehilite\" data-code-language=\"plain\">",
        "txt" => "<div class=\"codehilite\" data-code-language=\"txt\">",
        _ => return None,
    };
    Some(format!(
        "{open}<pre><span></span><code>{}\n</code></pre></div>",
        escape_code(source),
    ))
}

// A table's separator controls alignment and never reaches the inline
// renderer. Only the cells retained by the block parser can claim files.
fn table(
    block: &str,
    context: &Inline<'_>,
    html: &mut String,
    uploads: &mut BTreeSet<String>,
    markers: &mut Markers,
    realm_url: Option<&str>,
) -> Option<()> {
    let (true, Some(border), Some(separator)) = check_table(block) else {
        return None;
    };
    // A wide header followed by many short rows would otherwise expand
    // quadratically when the parser pads each row to the header width.
    if separator.len().checked_mul(block.lines().count())? > 4096
        || block.contains("```")
        || block.contains("~~~")
    {
        return None;
    }
    let separator: Vec<_> = separator.iter().map(String::as_str).collect();
    let (align, header, rows) = plan_table(block, border != 0, &separator);
    if !html.is_empty() {
        html.push('\n');
    }
    html.push_str("<table>\n<thead>\n");
    for (index, row) in std::iter::once(&header).chain(&rows).enumerate() {
        let tag = if index == 0 { "th" } else { "td" };
        html.push_str("<tr>\n");
        for (alignment, cell) in align.iter().zip(row) {
            html.push('<');
            html.push_str(tag);
            if let Some(alignment) = alignment {
                html.push_str(&format!(" style=\"text-align: {alignment};\""));
            }
            html.push('>');
            inline(context, html, uploads, markers, cell, realm_url)?;
            html.push_str(&format!("</{tag}>\n"));
        }
        html.push_str("</tr>\n");
        if index == 0 {
            html.push_str("</thead>\n<tbody>\n");
        }
    }
    if rows.is_empty() {
        // Python-Markdown adds one unstyled empty row for a header-only table.
        html.push_str("<tr>\n");
        for _ in &header {
            html.push_str("<td></td>\n");
        }
        html.push_str("</tr>\n");
    }
    html.push_str("</tbody>\n</table>");
    Some(())
}

// Hash headings, rules and fences have priority over lists and quotes.
fn continues_block(row: &str) -> bool {
    !row.is_empty()
        && (!row.starts_with('#')
            || (row.len() > 1 && !row.starts_with("##") && parse_heading(row).is_none()))
        && parse_horizontal_rule(row).is_none()
        && parse_fence_line(row).is_none()
}

// Locate the first opening run that has no full-width closer on this line.
// A shorter Python backtracking match can be superseded by a later full run.
fn open_code_delimiter(mut line: &str) -> Option<usize> {
    while let Some(start) = line.find('`') {
        let token = &line[start..];
        let width = token.bytes().take_while(|&ch| ch == b'`').count();
        let Some(matched) = find_inline_code(token, 0) else {
            return Some(width);
        };
        let code = matched.code?;
        if matched.start != 0 || matched.delimiter?.len() != width || code.starts_with('`') {
            return Some(width);
        }
        line = &token[2 * width + code.len()..];
    }
    None
}

fn closes_code_delimiter(line: &str, width: usize) -> bool {
    let mut run = 0;
    for ch in line.bytes().chain(std::iter::once(b' ')) {
        if ch == b'`' {
            run += 1;
        } else {
            if run == width {
                return true;
            }
            run = 0;
        }
    }
    false
}

fn join_paragraph_code<'line, 'source>(
    line: &'line str,
    lines: &mut std::iter::Peekable<impl Iterator<Item = &'source str> + Clone>,
) -> std::borrow::Cow<'line, str> {
    let Some(width) = open_code_delimiter(line) else {
        return std::borrow::Cow::Borrowed(line);
    };
    let mut joined = line.to_owned();
    let mut remaining = lines.clone();
    // These are paragraph continuations. Headings, rules, fences and list
    // block boundaries must never satisfy an opener in this paragraph.
    while let Some(next) = remaining.next_if(|row| {
        continues_block(row)
            && !row.starts_with('\x02')
            && !row.trim_start_matches(' ').starts_with('>')
            && list_kind(row).is_none()
    }) {
        joined.push('\n');
        joined.push_str(next);
        if closes_code_delimiter(next, width) {
            *lines = remaining;
            return std::borrow::Cow::Owned(joined);
        }
    }
    std::borrow::Cow::Borrowed(line)
}

impl Body {
    #[cfg(feature = "http")]
    pub(super) fn without_uploads(content: String, html: String) -> Self {
        Self {
            content,
            html,
            uploads: BTreeSet::new(),
            website_previews: None,
            ends_in_indented_code: false,
            markers: Markers::default(),
        }
    }

    #[cfg(any(feature = "http", test))]
    pub fn denied_group(&self) -> Option<&str> {
        self.markers.mentions.as_deref()?.denied_group.as_deref()
    }

    #[cfg(any(feature = "http", test))]
    pub fn wildcards(&self) -> super::scheduled_mentions::Wildcards {
        self.markers
            .mentions
            .as_deref()
            .map_or_else(Default::default, |mentions| mentions.wildcards)
    }

    #[cfg(feature = "http")]
    pub(super) fn individual_mentions(&self) -> &BTreeSet<i32> {
        static EMPTY: BTreeSet<i32> = BTreeSet::new();
        self.markers
            .mentions
            .as_deref()
            .map_or(&EMPTY, |mentions| &mentions.users)
    }

    #[cfg(feature = "http")]
    pub(super) fn group_mentions(&self) -> &BTreeSet<i32> {
        static EMPTY: BTreeSet<i32> = BTreeSet::new();
        self.markers
            .mentions
            .as_deref()
            .map_or(&EMPTY, |mentions| &mentions.groups)
    }

    pub fn unaffected_by(&self, pattern: &str) -> bool {
        excludes_linkifier(pattern, &self.markers)
    }

    #[cfg(test)]
    fn parse(raw: &str, max_length: usize) -> Option<Self> {
        Self::parse_for_realm(raw, max_length, None)
    }

    #[cfg(test)]
    fn parse_for_realm(raw: &str, max_length: usize, realm_url: Option<&str>) -> Option<Self> {
        let content = crate::draft_text::normalize_body(raw, max_length)
            .ok()?
            .into_owned();
        Self::render(content, realm_url, &Emoji::default())
    }

    #[cfg(test)]
    pub fn render(content: String, realm_url: Option<&str>, emoji: &Emoji<'_>) -> Option<Self> {
        Self::render_with_language(content, realm_url, emoji, "")
    }

    #[cfg(test)]
    pub fn render_with_language(
        content: String,
        realm_url: Option<&str>,
        emoji: &Emoji<'_>,
        language: &str,
    ) -> Option<Self> {
        Self::render_message(content, realm_url, emoji, language, &Mentions::default())
    }

    #[cfg(test)]
    pub fn render_message(
        content: String,
        realm_url: Option<&str>,
        emoji: &Emoji<'_>,
        language: &str,
        mentions: &Mentions,
    ) -> Option<Self> {
        Self::render_with_rules(
            content,
            realm_url,
            emoji,
            language,
            mentions,
            &Linkifiers::default(),
        )
    }

    pub fn render_with_rules(
        content: String,
        realm_url: Option<&str>,
        emoji: &Emoji<'_>,
        language: &str,
        mentions: &Mentions,
        rules: &Linkifiers<'_>,
    ) -> Option<Self> {
        let context = Inline {
            emoji,
            mentions,
            rules,
        };
        let (mut html, uploads, markers) =
            Self::render_blocks(&content, realm_url, &context, language)?;
        let ends_in_indented_code = html.ends_with('\n');
        if ends_in_indented_code {
            html.pop();
        }
        let body = Self {
            #[cfg(any(feature = "http", test))]
            content,
            html,
            uploads,
            #[cfg(feature = "http")]
            website_previews: None,
            markers,
            #[cfg(feature = "http")]
            ends_in_indented_code,
        };
        rules.covered(&body).then_some(body)
    }

    fn render_blocks(
        content: &str,
        realm_url: Option<&str>,
        context: &Inline<'_>,
        language: &str,
    ) -> Option<(String, BTreeSet<String>, Markers)> {
        // Match ZulipNormalizeWhitespace without changing the saved source.
        let content = separate_lists(content)?;
        let normalized;
        let source = if content.contains(['\r', '\t', '\x02', '\x03']) {
            normalized = normalize_joined_whitespace(content.as_bytes(), 4);
            normalized.as_slice()
        } else {
            content.as_bytes()
        };
        let lines = normalized_lines(source)
            .map(|line| std::str::from_utf8(line).expect("preserved UTF-8"));
        if source.windows(3).any(|s| s == b"```" || s == b"~~~") {
            let mut code_blocks = Vec::new();
            let expanded = expand_markdown_fences(lines, language, &mut code_blocks)?;
            return Self::render_lines(
                expanded.iter().map(|line| line.as_ref()),
                realm_url,
                context,
                &code_blocks,
                0,
            );
        }
        Self::render_lines(lines, realm_url, context, &[], 0)
    }

    fn render_lines<'a>(
        lines: impl Iterator<Item = &'a str> + Clone,
        realm_url: Option<&str>,
        context: &Inline<'_>,
        code_blocks: &[String],
        depth: usize,
    ) -> Option<(String, BTreeSet<String>, Markers)> {
        let mut html = String::new();
        let mut uploads = BTreeSet::new();
        let mut paragraph = false;
        let mut markers = Markers::default();
        let mut lines = lines.peekable();
        while let Some(line) = lines.next() {
            if line.starts_with('\x02') {
                if paragraph {
                    return None;
                }
                if !html.is_empty() {
                    html.push('\n');
                }
                if let Some(index) = line.strip_prefix(QUOTED_TRAILING_CODE) {
                    let code = code_blocks.get(index.parse::<usize>().ok()?)?;
                    html.push_str("<p>");
                    html.push_str(code);
                    html.push_str("<br>\n</p>");
                    continue;
                }
                html.push_str(match line {
                    SPOILER_START => r#"<div class="spoiler-block"><div class="spoiler-header">"#,
                    SPOILER_BODY => r#"</div><div class="spoiler-content" aria-hidden="true">"#,
                    SPOILER_END => "</div></div>",
                    _ => {
                        let index = line.strip_prefix(FENCED_CODE)?.parse::<usize>().ok()?;
                        code_blocks.get(index)?
                    }
                });
                continue;
            }
            if line.starts_with(['`', '~']) && parse_fence_line(line).is_some() {
                // This fence was exposed by stripping an ordinary quote marker.
                return None;
            }
            if !paragraph && line.starts_with("    ") {
                let mut code = vec![line];
                while let Some(row) = lines.next_if(|row| row.is_empty() || row.starts_with("    "))
                {
                    code.push(row);
                }
                indented_code(&mut html, &code)?;
                html.push('\n');
                continue;
            }
            // Headings split blocks before tables. Even two lines
            // containing only :| can form a table rather than emoji.
            if line.contains('|')
                && parse_heading(line).is_none()
                && lines.peek().is_some_and(|next| {
                    !next.is_empty() && next.bytes().all(|b| matches!(b, b'|' | b':' | b'-' | b' '))
                })
            {
                if paragraph {
                    return None;
                }
                let mut block = line.to_owned();
                while let Some(row) = lines.next_if(|row| {
                    !row.is_empty() && !row.starts_with('#') && parse_fence_line(row).is_none()
                }) {
                    block.push('\n');
                    block.push_str(row);
                }
                if lines
                    .peek()
                    .is_some_and(|row| row.starts_with('#') && parse_heading(row).is_none())
                {
                    return None;
                }
                table(
                    &block,
                    context,
                    &mut html,
                    &mut uploads,
                    &mut markers,
                    realm_url,
                )?;
                continue;
            }
            // A newline can be the whitespace separating an ATX marker
            // from its title, but a blank line ends the block.
            let joined;
            let line = if (1..=6).contains(&line.len())
                && line.bytes().all(|ch| ch == b'#')
                && let Some(title) = lines.next_if(|s| !s.is_empty())
            {
                joined = format!("{line}\n{title}");
                joined.as_str()
            } else {
                line
            };
            let heading = line.starts_with('#').then(|| parse_heading(line)).flatten();
            let rule = parse_horizontal_rule(line).is_some();
            if line.is_empty() || heading.is_some() || rule {
                if paragraph {
                    html.push_str("</p>");
                    paragraph = false;
                }
                if line.is_empty() {
                    continue;
                }
                if !html.is_empty() {
                    html.push('\n');
                }
                if let Some(heading) = heading {
                    let level = heading.level;
                    html.push_str(&format!("<h{level}>"));
                    inline(
                        context,
                        &mut html,
                        &mut uploads,
                        &mut markers,
                        heading.text,
                        realm_url,
                    )?;
                    html.push_str(&format!("</h{level}>"));
                } else {
                    html.push_str("<hr>");
                }
                continue;
            }
            if let Some(ordered) = list_kind(line) {
                if paragraph {
                    return None;
                }
                if !html.is_empty() {
                    html.push('\n');
                }
                List::read(line, ordered, depth, &mut lines)?.render(
                    context,
                    &mut html,
                    &mut uploads,
                    &mut markers,
                    realm_url,
                )?;
                continue;
            }
            if line.trim_start_matches(' ').starts_with('>') && split_quote(line).is_some() {
                if depth >= MAX_NESTING {
                    return None;
                }
                // A quote absorbs unmarked continuations until the next
                // block. Headings and rules split the outer block first.
                // Django silences mentions before stripping each quote
                // marker, even inside code spans and indented code blocks.
                let quoted: Vec<_> = std::iter::once(line)
                    .chain(std::iter::from_fn(|| {
                        lines.next_if(|row| continues_block(row))
                    }))
                    .map(|row| {
                        if row.contains("@*") {
                            std::borrow::Cow::Owned(
                                crate::markdown_mentions::silence_quoted_mentions(row),
                            )
                        } else {
                            std::borrow::Cow::Borrowed(row)
                        }
                    })
                    .collect();
                let quoted: Vec<_> = quoted.iter().map(|row| strip_quote_marker(row)).collect();
                // A final empty marker can leave a trailing hard break.
                if quoted.last() == Some(&"") {
                    return None;
                }
                let (inner, files, used) = Self::render_lines(
                    quoted.iter().copied(),
                    realm_url,
                    context,
                    code_blocks,
                    depth + 1,
                )?;
                if paragraph {
                    html.push_str("</p>");
                    paragraph = false;
                }
                if !html.is_empty() {
                    html.push('\n');
                }
                html.push_str("<blockquote>\n");
                html.push_str(&inner);
                html.push_str("\n</blockquote>");
                uploads.extend(files);
                if let Some(effects) = used.mentions {
                    if effects.denied_group.is_some() {
                        return None;
                    }
                    let mentions = markers.mention_effects();
                    mentions.wildcards.channel |= effects.wildcards.channel;
                    mentions.wildcards.topic |= effects.wildcards.topic;
                    mentions.groups.extend(effects.groups);
                    mentions.users.extend(effects.users);
                }
                markers.hash |= used.hash;
                markers.dash |= used.dash;
                continue;
            }
            if !paragraph && !html.is_empty() {
                html.push('\n');
            }
            let line = join_paragraph_code(line, &mut lines);
            html.push_str(if paragraph { "<br>\n" } else { "<p>" });
            paragraph = true;
            inline(
                context,
                &mut html,
                &mut uploads,
                &mut markers,
                &line,
                realm_url,
            )?;
        }
        if paragraph {
            html.push_str("</p>");
        }
        Some((html, uploads, markers))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_include_continuations_and_preserve_block_boundaries() {
        let body = Body::parse(
            "a\n> # Quote\n> first\n>\n>> second\ncontinuation\n---\n > third\n\n> fourth",
            10000,
        )
        .unwrap();
        assert_eq!(
            body.html,
            concat!(
                "<p>a</p>\n<blockquote>\n<h1>Quote</h1>\n<p>first</p>\n",
                "<blockquote>\n<p>second<br>\ncontinuation</p>\n</blockquote>\n",
                "</blockquote>\n<hr>\n<blockquote>\n<p>third</p>\n</blockquote>\n",
                "<blockquote>\n<p>fourth</p>\n</blockquote>"
            )
        );
        assert!(body.unaffected_by("#(?P<id>[0-9]+)"));
        assert!(render(">     @**all**").unwrap().contains("@_**all**"));
        assert!(render("> text\n>").is_none());
        assert!(render(&format!("{} text", ">".repeat(16))).is_some());
        assert!(render(&format!("{} text", ">".repeat(17))).is_none());
    }

    #[test]
    fn quoted_documents_retain_linkifier_checks_and_ignore_code() {
        let body = Body::parse(
            ">> [file](/user_uploads/1/a-b.pdf)\n>\n>     [source](/user_uploads/1/b.csv)",
            10000,
        )
        .unwrap();
        assert!(!body.unaffected_by("A-(?P<id>[0-9]+)"));
        assert_eq!(body.uploads, BTreeSet::from(["1/a-b.pdf".to_owned()]));
        assert!(body.html.ends_with("</code></pre></div>\n\n</blockquote>"));
    }

    #[test]
    fn spoilers_render_the_header_and_body_as_independent_blocks() {
        let body = Body::parse("~~~spoiler **See**\n@**all**\n~~~", 500).unwrap();
        assert!(body.wildcards().channel);
        assert!(body.html.contains("<p><strong>See</strong></p>"));
        assert!(
            body.html
                .contains(r#"<div class="spoiler-content" aria-hidden="true">"#)
        );
        assert!(body.html.ends_with("</p>\n</div></div>"));
        let literal = render("\x02start\n\x02body\n\x02end").unwrap();
        assert_eq!(literal, "<p>start<br>\nbody<br>\nend</p>");
    }

    #[test]
    fn fenced_quotes_use_blockquote_markup_and_isolate_the_next_line() {
        let expected = render("Intro\n\n> **Body**\n>\n> @**all**\n\nNext").unwrap();
        for header in ["quote", "QUOTED", "{.quote}"] {
            let raw = format!("Intro\n~~~{header}\n**Body**\n\n@**all**\n~~~\nNext");
            let body = Body::parse(&raw, 1000).unwrap();
            assert_eq!(body.html, expected);
            assert!(!body.wildcards().channel);
            assert_eq!(body.content, raw);
        }
        let default_quote =
            Body::render_with_language("~~~\n**Hi**\n~~~".into(), None, &Emoji::default(), "quote")
                .unwrap();
        assert_eq!(default_quote.html, render("> **Hi**").unwrap());
        assert!(render("~~~quote").is_none());
        assert!(render("~~~quote\n```text\nHi\n```\n~~~").is_none());
        assert!(
            render("```\n~~~quote\nHi\n~~~\n```")
                .unwrap()
                .contains("<code>~~~quote\nHi\n~~~\n</code>")
        );
    }

    #[test]
    fn nested_fenced_code_keeps_its_lines_literal_inside_a_quote() {
        let body = Body::parse(
            "First\n~~~quote\nBefore\n```text\n[doc](/user_uploads/1/a.txt)\n@**all**\nx < y\n```\nAfter\n~~~\nLast",
            1000,
        )
        .unwrap();
        assert_eq!(
            body.html,
            concat!(
                "<p>First</p>\n<blockquote>\n<p>Before</p>\n",
                "<div class=\"codehilite\" data-code-language=\"Text only\"><pre><span></span><code>",
                "[doc](/user_uploads/1/a.txt)\n@**all**\nx &lt; y\n</code></pre></div>",
                "\n<p>After</p>\n</blockquote>\n<p>Last</p>",
            )
        );
        assert!(body.uploads.is_empty());
        assert!(!body.wildcards().channel);
    }

    #[test]
    fn consumes_literal_fences_and_respects_the_realm_language() {
        let source = "intro\n```\n\n[doc](/user_uploads/1/a.txt)  \n<x> & :smile: \n```\nEnd";
        assert!(
            Body::render_with_language(source.into(), None, &Emoji::default(), "python").is_none()
        );
        let body =
            Body::render_with_language(source.into(), None, &Emoji::default(), "text").unwrap();
        assert_eq!(
            body.html,
            concat!(
                "<p>intro</p>\n<div class=\"codehilite\" data-code-language=\"Text only\"><pre><span></span><code>",
                "[doc](/user_uploads/1/a.txt)\n&lt;x&gt; &amp; :smile:\n</code></pre></div>\n<p>End</p>"
            )
        );
        assert!(body.uploads.is_empty());
        assert_eq!(body.content, source);
        assert!(Body::parse("```python\nprint(12)\n```", 10000).is_none());
        assert!(Body::parse("```\n#!/bin/bash\n```", 10000).is_none());
    }

    #[test]
    fn drops_empty_fences_before_blocks_and_closes_at_end_of_input() {
        assert_eq!(
            Body::parse("a\n~~~\n~~~\nb", 1000).unwrap().html,
            "<p>a<br>\nb</p>"
        );
        let with_empty = Body::parse("a|b\n--|--\nx|y\n```\n```\nd|e", 1000).unwrap();
        assert_eq!(
            with_empty.html,
            Body::parse("a|b\n--|--\nx|y\nd|e", 1000).unwrap().html
        );
        assert_eq!(
            Body::parse("~~~~\n~~~\nhello", 1000).unwrap().html,
            "<div class=\"codehilite\"><pre><span></span><code>~~~\nhello\n</code></pre></div>"
        );
    }

    #[test]
    fn renders_literal_leading_periods() {
        for (source, html) in [
            (
                ".A line starting with a dot.",
                "<p>.A line starting with a dot.</p>",
            ),
            ("**.env**", "<p><strong>.env</strong></p>"),
            (
                "example.com",
                r#"<p><a href="http://example.com">example.com</a></p>"#,
            ),
        ] {
            let rendered = Body::render(source.to_owned(), None, &Emoji::default()).unwrap();
            assert_eq!(rendered.html, html);
        }
    }

    #[test]
    fn preserves_literal_code_and_excludes_its_links_and_markers() {
        let body = Body::parse(
            "Intro\n\n\tA|B\n\t--|--\n\tx|y\n\n    [doc](/user_uploads/1/a.txt)\n    <a> & #123 :smile:  \n\n# End",
            10000
        ).unwrap();
        assert_eq!(
            body.html,
            concat!(
                "<p>Intro</p>\n<div class=\"codehilite\"><pre><span></span><code>",
                "A|B\n--|--\nx|y\n\n[doc](/user_uploads/1/a.txt)\n",
                "&lt;a&gt; &amp; #123 :smile:\n</code></pre></div>\n\n<h1>End</h1>"
            )
        );
        assert!(body.uploads.is_empty());
        assert!(body.unaffected_by("BUG-[0-9]+"));
        assert!(body.unaffected_by("#[0-9]+"));
        assert!(Body::parse("    :::python\n    print(1)", 10000).is_none());
        assert!(Body::parse("    #!/bin/bash\n    ls", 10000).is_none());
    }

    #[test]
    fn separates_lists_before_expanding_tabs_in_code() {
        let body =
            Body::parse("    a\n    * b\n    c\n\t* d\n\n    \u{a0}\n\nNext", 10000).unwrap();
        assert_eq!(
            body.html,
            concat!(
                "<div class=\"codehilite\"><pre><span></span><code>",
                "a\n\n* b\nc\n* d\n</code></pre></div>\n\n<p>Next</p>"
            )
        );
    }

    #[test]
    fn preserves_nonbreaking_space_inside_bold_list_text() {
        let body = Body::parse("Compte.\n- **Ancien role\u{a0}:** Member", 1000).unwrap();
        assert_eq!(
            body.html,
            "<p>Compte.</p>\n<ul>\n<li><strong>Ancien role\u{a0}:</strong> Member</li>\n</ul>"
        );
    }

    #[test]
    fn aligns_table_cells_and_only_claims_visible_uploads() {
        let body = Body::parse(
            "## Files\n| Caption | File |\n| :- | -: |\n| **text** | [doc](/user_uploads/1/a.txt) | [hidden](/user_uploads/1/b.txt) |\n| `a|b` |\n\nEnd", 10000
        ).unwrap();
        assert_eq!(
            body.html,
            concat!(
                "<h2>Files</h2>\n<table>\n<thead>\n<tr>\n",
                "<th style=\"text-align: left;\">Caption</th>\n<th style=\"text-align: right;\">File</th>\n",
                "</tr>\n</thead>\n<tbody>\n<tr>\n",
                "<td style=\"text-align: left;\"><strong>text</strong></td>\n",
                "<td style=\"text-align: right;\"><a href=\"/user_uploads/1/a.txt\">doc</a></td>\n",
                "</tr>\n<tr>\n<td style=\"text-align: left;\"><code>a|b</code></td>\n",
                "<td style=\"text-align: right;\"></td>\n</tr>\n</tbody>\n</table>\n<p>End</p>"
            )
        );
        assert_eq!(body.uploads, BTreeSet::from(["1/a.txt".to_owned()]));
        assert!(body.unaffected_by("BUG-[0-9]+"));
        assert!(body.unaffected_by("#[0-9]+"));
    }

    #[test]
    fn pads_header_only_tables_and_limits_expansion() {
        let body = Body::parse(":|\n:|", 10000).unwrap();
        assert_eq!(
            body.html,
            concat!(
                "<table>\n<thead>\n<tr>\n<th style=\"text-align: center;\">:</th>\n",
                "</tr>\n</thead>\n<tbody>\n<tr>\n<td></td>\n</tr>\n</tbody>\n</table>"
            )
        );
        let large = format!(
            "{}x\n{}-{}",
            "x|".repeat(100),
            "-|".repeat(100),
            "\nx".repeat(100)
        );
        assert!(Body::parse(&large, 10000).is_none());
    }

    #[test]
    fn only_skips_linkifiers_when_a_required_marker_is_absent() {
        fn excludes(pattern: &str, content: &str) -> bool {
            let mut markers = Markers::default();
            markers.record(content);
            super::excludes_linkifier(pattern, &markers)
        }
        for pattern in [
            "#D(?P<id>[0-9]+)",
            "zulip-(?P<repo>[a-zA-Z-_0-9]+)#(?P<id>[0-9]{2,8})",
        ] {
            assert!(excludes(pattern, "hello"));
            assert!(!excludes(pattern, "zulip-chat#123"));
        }
        for pattern in [
            "#?abc",
            "#*abc",
            "x-{0,1}abc",
            "x-abc|abc",
            "(?:#)?abc",
            "[-#]abc",
            "(?i)abc",
            "abc",
        ] {
            assert!(!excludes(pattern, "abc"), "{pattern}");
        }
    }

    #[test]
    fn normalizes_line_endings_only_during_rendering() {
        let raw = "##\r\nHello\r---\r\nFirst\r\nNext";
        let body = Body::parse(raw, 500).unwrap();
        assert_eq!(body.content, raw);
        assert_eq!(body.html, "<h2>Hello</h2>\n<hr>\n<p>First<br>\nNext</p>");
        assert!(Body::parse("##\r\n\r\nNext", 500).is_none());
        assert_eq!(
            render("a\tbc\n  \nx\x02y\x03").as_deref(),
            Some("<p>a   bc</p>\n<p>xy</p>")
        );
    }

    #[test]
    fn separates_blocks_and_only_checks_inline_text_for_linkifier_markers() {
        let body = Body::parse("Intro\n### **عنوان** ###\nSee\nthis\n---\n\n# Last", 500).unwrap();
        assert_eq!(
            body.html,
            "<p>Intro</p>\n<h3><strong>عنوان</strong></h3>\n<p>See<br>\nthis</p>\n<hr>\n<h1>Last</h1>"
        );
        assert!(body.unaffected_by("#D(?P<id>[0-9]+)"));
        assert!(body.unaffected_by("zulip-(?P<id>[0-9]+)"));
        assert!(
            Body::parse("# `#D23`", 500)
                .unwrap()
                .unaffected_by("#D(?P<id>[0-9]+)")
        );
        assert_eq!(Body::parse("___\n* * *", 500).unwrap().html, "<hr>\n<hr>");
    }

    #[test]
    fn claims_only_same_host_uploads_and_rewrites_only_the_canonical_origin() {
        fn render(text: &str) -> Option<Body> {
            Body::parse_for_realm(text, 500, Some("https://chat.example:443"))
        }
        let body = render("[گزارش](https://chat.example:443/user_uploads/1/گزارش.CSV) [copy](http://chat.example:443/user_uploads/1/گزارش.CSV)").unwrap();
        assert_eq!(body.uploads, BTreeSet::from(["1/گزارش.CSV".to_owned()]));
        assert_eq!(
            body.html,
            r#"<p><a href="user_uploads/1/گزارش.CSV">گزارش</a> <a href="http://chat.example:443/user_uploads/1/گزارش.CSV">copy</a></p>"#
        );
        for prefix in [
            "https://chat.example/",
            "https://chat.example:444/",
            "https://chat.example:443@other.example/",
            "//chat.example:443/",
            "",
            "https://chat.example.invalid:443/",
            "https://chat.example:443//",
        ] {
            assert!(
                render(&format!("[file]({prefix}user_uploads/1/data.xlsx)")).is_none(),
                "{prefix}"
            );
        }
    }

    #[test]
    fn document_queries_do_not_change_attachment_identity() {
        let body = Body::parse(
            "[code](/user_uploads/1/a%20b.rs?download=1&raw=true) [page](/user_uploads/1/a%20b.rs#page=2)",
            500,
        ).unwrap();
        assert_eq!(body.uploads, BTreeSet::from(["1/a%20b.rs".to_owned()]));
        assert_eq!(
            body.html,
            r#"<p><a href="/user_uploads/1/a%20b.rs?download=1&amp;raw=true">code</a> <a href="/user_uploads/1/a%20b.rs#page=2">page</a></p>"#
        );
        for suffix in ["?x=%", "#", "?#page=1", "?x=%2F"] {
            assert!(Body::parse(&format!("[f](/user_uploads/1/a.txt{suffix})"), 500).is_none());
        }
    }

    #[test]
    fn quoted_documents_are_deduplicated_across_the_whole_message() {
        let links = (0..64)
            .map(|n| format!("> [f](/user_uploads/1/{n}.txt)"))
            .collect::<Vec<_>>()
            .join("\n\n");
        let text = format!("{links}\n\n[f](/user_uploads/1/0.txt)");
        assert_eq!(Body::parse(&text, 10000).unwrap().uploads.len(), 64);
    }

    #[test]
    fn local_uploads_do_not_require_a_known_extension() {
        for name in [
            "README",
            "data.bin",
            "...mp4",
            "movie.MPG4.gz",
            "x.webm.gz.gz",
        ] {
            let path = format!("1/archive/{name}");
            let link = format!("[file](/user_uploads/{path}?download=1#start)");
            let body = Body::parse(&link, 500).unwrap();
            assert_eq!(body.uploads, BTreeSet::from([path]));
        }
        assert!(!video_path("1/archive/...mp4"));
        assert!(!video_path("1/archive/x.webm.gz.gz"));
        assert!(!video_path("1/archive/x.webm.GZ"));
        assert!(video_path("1/archive/.file.webm.gz"));
        assert!(Body::parse("[f](/user_uploads/a.txt?video=a.mp4)", 500).is_none());
    }

    #[test]
    fn only_embeds_safe_local_document_urls() {
        let valid = Body::parse("[report](/user_uploads/1/a/report.pdf)", 500).unwrap();
        assert!(valid.uploads.contains("1/a/report.pdf"));
        for content in [
            "[doc](/user_uploads/a.txt?download=\"x\")",
            "[doc](/user_uploads/a.txt#\"onclick=\"a.txt)",
            "[doc](/user_uploads/../a.txt)",
            "[doc](/user_uploads/a%22.txt)",
            "[doc](/user_uploads/image.png)",
            "[<b>](/user_uploads/a.txt)",
            "[doc](https://example.com/user_uploads/a.txt)",
        ] {
            assert!(Body::parse(content, 500).is_none(), "{content}");
        }
    }

    fn render(raw: &str) -> Option<String> {
        Some(Body::parse(raw, 10000)?.html)
    }

    #[test]
    fn paragraph_code_spans_preserve_line_breaks_and_skip_uploads() {
        let source = "هر دو `` one`two\n <&> /user_uploads/1/file.txt\n end `` جمله\nکار";
        let body = Body::parse(source, 500).unwrap();
        assert_eq!(
            body.html,
            "<p>هر دو <code> one`two\n &lt;&amp;&gt; /user_uploads/1/file.txt\n end </code> جمله<br>\nکار</p>"
        );
        assert!(body.uploads.is_empty());
        assert!(render("first `a\n\nend` after").is_none());
        assert!(render("first `a\n# heading` after").is_none());
        assert_eq!(
            render("> Quote `first\n> second` end").unwrap(),
            "<blockquote>\n<p>Quote <code>first\nsecond</code> end</p>\n</blockquote>",
        );
    }

    #[test]
    fn separates_blocks_and_escapes_inline_code() {
        assert_eq!(
            render("one\ntwo\n\n\n**next**\n`a < b && b > 0`"),
            Some("<p>one<br>\ntwo</p>\n<p><strong>next</strong><br>\n<code>a &lt; b &amp;&amp; b &gt; 0</code></p>".into())
        );
        assert_eq!(
            render("see `<script>`."),
            Some("<p>see <code>&lt;script&gt;</code>.</p>".into())
        );
        let link = "[report](/user_uploads/1/a/report.pdf)";
        let body = Body::parse(
            &format!("{link}\n{link}\n\n[file](/user_uploads/1/b.txt)"),
            500,
        )
        .unwrap();
        assert_eq!(body.uploads.len(), 2);
        assert_eq!(body.html.matches("<a href=").count(), 3);
    }

    #[test]
    fn multi_backtick_code_preserves_source_and_ignores_markup() {
        let body = Body::parse(
            "` outer ` ```    space    ``` and `` `<&nbsp;>` #123 [file](/user_uploads/1/a.txt) ``.",
            10000,
        )
        .unwrap();
        assert_eq!(
            body.html,
            "<p><code> outer </code> <code>    space    </code> and <code> `&lt;&amp;nbsp;&gt;` #123 [file](/user_uploads/1/a.txt) </code>.</p>"
        );
        assert!(body.uploads.is_empty());
        assert!(body.unaffected_by("#[0-9]+"));
        assert_eq!(
            render("`a``b`").as_deref(),
            Some("<p><code>a``b</code></p>")
        );
        for content in ["unclosed ``code", "before ``a` b\nc`` d``"] {
            assert!(render(content).is_none());
        }
    }

    #[test]
    fn mixes_disjoint_spans_and_escapes_text_once() {
        assert_eq!(
            render("سلام، **دنیا**! `x` و *y*."),
            Some("<p>سلام، <strong>دنیا</strong>! <code>x</code> و <em>y</em>.</p>".into())
        );
        assert_eq!(
            render("See: ***A & B***. ~~old~~ `<one>` `&two` and 1 < 2 > 0"),
            Some("<p>See: <strong><em>A &amp; B</em></strong>. <del>old</del> <code>&lt;one&gt;</code> <code>&amp;two</code> and 1 &lt; 2 &gt; 0</p>".into())
        );
        let body = Body::parse(
            "See [فایل](/user_uploads/1/a.pdf) and `[x](/user_uploads/1/b.txt)`.",
            500,
        )
        .unwrap();
        assert_eq!(body.uploads, BTreeSet::from(["1/a.pdf".into()]));
        assert_eq!(
            body.html,
            r#"<p>See <a href="/user_uploads/1/a.pdf">فایل</a> and <code>[x](/user_uploads/1/b.txt)</code>.</p>"#
        );
    }

    #[test]
    fn keeps_references_outside_inline_code_and_escapes_literal_ampersands() {
        assert_eq!(
            render("A & B &amp; &lt; &#38; &#x1F680; `<&amp;>`").as_deref(),
            Some("<p>A &amp; B &amp; &lt; &#38; &#x1F680; <code>&lt;&amp;amp;&gt;</code></p>")
        );
        assert_eq!(render("A &amp B").as_deref(), Some("<p>A &amp;amp B</p>"));
        assert_eq!(render("س &amp; ص").as_deref(), Some("<p>س &amp; ص</p>"));
        assert!(render("A &bad-name; B").is_none());
    }

    #[test]
    fn truncates_before_rendering_and_extracting_links() {
        let body = Body::parse(
            "سلام [فایل](/user_uploads/1/a.pdf)",
            4 + MESSAGE_TRUNCATION_SUFFIX.len(),
        )
        .unwrap();
        assert_eq!(body.content, "سلام\n[message truncated]");
        assert_eq!(body.html, "<p>سلام<br>\n[message truncated]</p>");
        assert!(body.uploads.is_empty());
    }

    #[test]
    fn matching_title_attribute_is_minimized() {
        assert_eq!(
            render("[Docs](example.org 'title')").unwrap(),
            r#"<p><a href="http://example.org" title>Docs</a></p>"#
        );
    }

    #[test]
    fn named_links_use_atomic_labels_and_escape_titles() {
        let body = Body::parse(
            r#"[A & B](example.org/doc "FAQ & Help") [**team**](a@example.org) [](https://example.org/a(b))"#,
            500,
        ).unwrap();
        assert_eq!(
            body.html,
            concat!(
                r#"<p><a href="http://example.org/doc" title="FAQ &amp; Help">A &amp; B</a> "#,
                r#"<a href="mailto:a@example.org">**team**</a> "#,
                r#"<a href="https://example.org/a(b)">https://example.org/a(b)</a></p>"#
            )
        );
        assert!(body.uploads.is_empty());
    }

    #[test]
    fn reply_links_preserve_character_references_and_text_direction() {
        let body = Body::parse_for_realm(
            r#"[علی | A &#38; &#60;B&#62;](https://chat.test/#narrow/dm/1/near/3 "zulip-message-reply")"#,
            500,
            Some("https://chat.test"),
        ).unwrap();
        assert_eq!(
            body.html,
            concat!(
                r##"<p><a class="message-reply-link" href="#narrow/dm/1/near/3">"##,
                r#"<strong class="message-reply-sender" dir="auto">علی</strong>"#,
                r#"<span class="message-reply-excerpt" dir="auto">A &#38; &#60;B&#62;</span></a></p>"#
            )
        );
        assert!(body.uploads.is_empty());
        for label in ["<img src=x>", "a | <script>", "a | @**all**"] {
            let source = format!(r#"[{label}](#narrow/dm/1/near/3 "zulip-message-reply")"#);
            assert!(Body::parse(&source, 500).is_none());
        }
    }

    #[test]
    fn legacy_reply_links_support_a_middle_dot_or_an_unsplit_label() {
        let body = Body::parse(
            r#"[A &#183; B & C](#narrow/channel/2-core/topic/hello/near/4 "zulip-message-reply") [hello](#narrow/dm/1/near/3 "zulip-message-reply")"#,
            500,
        ).unwrap();
        assert_eq!(
            body.html,
            concat!(
                r##"<p><a class="message-reply-link" href="#narrow/channel/2-core/topic/hello/near/4">"##,
                r#"<strong class="message-reply-sender" dir="auto">A</strong>"#,
                r#"<span class="message-reply-excerpt" dir="auto">B &amp; C</span></a> "#,
                r##"<a class="message-reply-link" href="#narrow/dm/1/near/3">hello</a></p>"##
            )
        );
    }

    #[test]
    fn timestamps_keep_source_text_and_convert_to_utc() {
        let body = Body::parse(
            "At <time:2024-03-01T01:15+03:30> or <time:2020-W53-7>.",
            500,
        )
        .unwrap();
        assert_eq!(
            body.html,
            concat!(
                r#"<p>At <time datetime="2024-02-29T21:45:00Z">2024-03-01T01:15+03:30</time> "#,
                r#"or <time datetime="2021-01-03T00:00:00Z">2020-W53-7</time>.</p>"#,
            )
        );
        assert!(body.unaffected_by("zulip-(?P<id>[0-9]+)"));
    }

    #[test]
    fn invalid_timestamps_are_escaped_and_code_is_literal() {
        assert_eq!(
            render("<time:2023-02-29> `<time:2024-02-29>`").as_deref(),
            Some("<p>&lt;time:2023-02-29&gt; <code>&lt;time:2024-02-29&gt;</code></p>")
        );
        for text in [
            "<time:2024-02-29<12:30>",
            "<time:2024-02-29&12:30>",
            "<time:2024-02-29",
            "<time::rocket:>",
        ] {
            assert!(render(text).is_none());
        }
    }

    #[test]
    fn named_links_cannot_bypass_upload_or_scheme_validation() {
        for raw in [
            "[x](javascript:alert(1))",
            "[x](file:///a.txt)",
            "[x](/a/../user_uploads/1/a.txt)",
            "[x](//example.com)",
            "https://example.org/a.png",
            "[x](https://example.org/user_uploads/1/a.txt)",
            "[x](https://example.org/ \"x\" onload=\"y\")",
            "[@**A**](https://example.org/)",
        ] {
            assert!(Body::parse(raw, 500).is_none(), "{raw}");
        }
    }

    #[test]
    fn autolinks_respect_link_boundaries_and_code() {
        let body = Body::parse(
            "See (example.com/a), https://docs.example.org/?a=1&b=2.\nContact a.b@example.com or `b@example.com`",
            500,
        ).unwrap();
        assert_eq!(
            body.html,
            concat!(
                r#"<p>See (<a href="http://example.com/a">example.com/a</a>), "#,
                r#"<a href="https://docs.example.org/?a=1&amp;b=2">https://docs.example.org/?a=1&amp;b=2</a>.<br>"#,
                "\n",
                r#"Contact <a href="mailto:a.b@example.com">a.b@example.com</a> or <code>b@example.com</code></p>"#
            )
        );
        assert!(body.uploads.is_empty());
    }

    #[test]
    fn escapes_angle_brackets_around_email_autolinks() {
        let body = Body::parse("**From:** Test Sender <sender@example.test>", 500).unwrap();
        assert_eq!(
            body.html,
            r#"<p><strong>From:</strong> Test Sender &lt;<a href="mailto:sender@example.test">sender@example.test</a>&gt;</p>"#
        );
    }

    #[test]
    fn matches_autolinks_before_emoji_shortcodes() {
        let link = "bitcoin:1BoatSLRHtKNngkdXEeobR76b53LETtpyT";
        assert_eq!(
            render(&format!("{link}: next")).unwrap(),
            format!(r#"<p><a href="{link}">{link}</a>: next</p>"#)
        );
    }

    #[test]
    fn automatic_upload_links_keep_the_absolute_label() {
        let raw = "https://chat.example/user_uploads/1/a.txt?download=1";
        let body = Body::parse_for_realm(raw, 500, Some("https://chat.example")).unwrap();
        assert_eq!(
            body.html,
            format!(r#"<p><a href="user_uploads/1/a.txt?download=1">{raw}</a></p>"#)
        );
        assert_eq!(body.uploads, BTreeSet::from(["1/a.txt".to_owned()]));
        assert!(Body::parse(raw, 500).is_none());
        assert!(Body::parse_for_realm(raw, 500, Some("https://elsewhere.example")).is_none());
    }

    #[test]
    fn delegates_ambiguous_links_and_special_previews() {
        for raw in [
            "https://example.com/a.webp?x=3",
            "https://example.com/film.mp4",
            "https://example.com/download?name=film.mov",
            "https://www.dropbox.com/about",
            "file:///example.com",
            "https://example.com/a&amp;b",
            "javascript:alert(1)",
        ] {
            assert!(Body::parse(raw, 500).is_none(), "{raw}");
        }
    }

    #[test]
    fn renders_shared_dropbox_files_as_links() {
        let url = "https://www.dropbox.com/scl/fi/a";
        let rendered = Body::parse(url, 500).unwrap();
        assert_eq!(
            rendered.html,
            format!(r#"<p><a href="{url}">{url}</a></p>"#)
        );
    }

    #[test]
    fn keeps_unicode_upload_labels_and_paths() {
        let body = Body::parse("[日本語](/user_uploads/1/Überblick.csv)", 500).unwrap();
        assert!(body.uploads.contains("1/Überblick.csv"));
        assert_eq!(
            body.html,
            r#"<p><a href="/user_uploads/1/Überblick.csv">日本語</a></p>"#
        );
    }

    #[test]
    fn preserves_unicode_text_without_normalizing_combining_marks() {
        let line = "سلام؛ **دُنیا**، Καλημέρα！你好。नमस्ते cafe\u{301} ١٢٫٥ €";
        assert_eq!(
            render(line).unwrap(),
            "<p>سلام؛ <strong>دُنیا</strong>، Καλημέρα！你好。नमस्ते cafe\u{301} ١٢٫٥ €</p>"
        );
        for ambiguous in ["ℹ️", "1️⃣", "café.com", "سلام <script>"] {
            assert!(render(ambiguous).is_none(), "{ambiguous}");
        }
    }

    #[test]
    fn only_renders_unambiguous_blocks() {
        assert_eq!(
            render("سلام **دنیا**."),
            Some("<p>سلام <strong>دنیا</strong>.</p>".into())
        );
        assert_eq!(render("An *edit*"), Some("<p>An <em>edit</em></p>".into()));
        assert_eq!(render("~~later~~"), Some("<p><del>later</del></p>".into()));
        assert_eq!(render("# heading").as_deref(), Some("<h1>heading</h1>"));
        assert_eq!(render("a\n# b").as_deref(), Some("<p>a</p>\n<h1>b</h1>"));
        for text in [
            "<script>",
            "a.b",
            "* item\n  1. nested",
            "[file](/user_uploads/x)",
            "a\n####### b",
            "`hello` <b>",
            "```code",
            "۱. @**مثال**",
            "1. example\n\n    indented",
            "> ```\n> x\n> ```",
            "text ![image](/user_uploads/1/a.txt?download=%22)",
            "[doc](/user_uploads/1/a.txt) <script>",
            "@**Me**",
            "**a *b***",
            ":smile:",
            "😀",
        ] {
            assert!(render(text).is_none(), "{text}");
        }
    }

    #[test]
    fn punctuation_outside_markup_is_literal() {
        for line in [
            "#heading",
            "2026-03-14 @team شماره #۱۲",
            "status_ok = 80% + 10% / {n} | 2^3",
        ] {
            assert_eq!(render(line).unwrap(), format!("<p>{line}</p>"));
        }
        for raw in ["- # next", "- - next", "* + next", "**See #D12**"] {
            assert!(render(raw).is_none(), "{raw}");
        }
    }
}
