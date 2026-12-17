use std::collections::BTreeSet;

use crate::{
    draft_text::MESSAGE_TRUNCATION_SUFFIX, markdown_code::escape_code,
    markdown_emphasis::find_emphasis, markdown_upload::local_upload_path,
};

fn word_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric()
        || ch == '\u{200c}'
        || (('\u{0600}'..='\u{06ff}').contains(&ch) && ch.is_alphanumeric())
}

// Keep potential domains, emoji shortcodes, HTML tags and entities on
// the Django path. Text accepted here still needs HTML escaping.
fn text(html: &mut String, input: &str) -> Option<()> {
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '&' => html.push_str("&amp;"),
            '>' => html.push_str("&gt;"),
            '<' if chars.peek() == Some(&' ') => html.push_str("&lt;"),
            '.' | ':' if matches!(chars.peek(), None | Some(' ')) => html.push(ch),
            ' ' | ',' | '!' | '?' | '\'' | '"' | '(' | ')' | '،' | '؟' => html.push(ch),
            _ if word_char(ch) => html.push(ch),
            _ => return None,
        }
    }
    Some(())
}

fn emphasis<'a>(html: &mut String, input: &'a str) -> Option<&'a str> {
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
    text(html, span.text)?;
    html.push_str(close);
    Some(span.after)
}

fn inline(
    html: &mut String,
    uploads: &mut BTreeSet<String>,
    mut line: &str,
    realm_url: Option<&str>,
) -> Option<()> {
    if line == MESSAGE_TRUNCATION_SUFFIX.trim_start() {
        html.push_str(line);
        return Some(());
    }
    let after_digits = line.trim_start_matches(char::is_numeric);
    if line.starts_with([' ', '>']) || (after_digits != line && after_digits.starts_with(". ")) {
        return None;
    }
    // Consume a complete span at a time. Never feed code, URLs or the
    // generated HTML back through the inline parser.
    while let Some(start) = line.find(['*', '~', '`', '[']) {
        let (before, token) = line.split_at(start);
        text(html, before)?;
        if let Some(rest) = token.strip_prefix('`') {
            let (code, after) = rest.split_once('`')?;
            if code.is_empty() || code.chars().any(char::is_control) || after.starts_with('`') {
                return None;
            }
            html.push_str("<code>");
            html.push_str(&escape_code(code));
            html.push_str("</code>");
            line = after;
        } else {
            if !before.is_empty() && !before.ends_with([' ', '(']) {
                return None;
            }
            if token.starts_with('[') {
                let (link, after) = token.split_at(token.find(')')? + 1);
                let (path, anchor) = document(link, realm_url)?;
                html.push_str(&anchor);
                uploads.insert(path.to_owned());
                // Bound sequential attachment lookups on the shared writer.
                if uploads.len() > 16 {
                    return None;
                }
                line = after;
            } else {
                line = emphasis(html, token)?;
            }
        }
    }
    text(html, line)
}

fn document<'a>(content: &'a str, realm_url: Option<&str>) -> Option<(&'a str, String)> {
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
    // URL syntax and previews outside this set need the full renderer.
    if url.contains(['?', '#', '%'])
        || !path
            .chars()
            .all(|c| word_char(c) || matches!(c, '/' | '_' | '.' | '-' | '~'))
        || !matches!(
            path.rsplit_once('.')?.1.to_ascii_lowercase().as_str(),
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
        )
        || label.trim().is_empty()
        || label.trim() != label
        || !label
            .chars()
            .all(|c| word_char(c) || matches!(c, ' ' | '.' | '-'))
    {
        return None;
    }
    // Matching the host is enough to claim a file. Only a matching
    // scheme *and* host result in a relative href.
    let href = realm_url
        .and_then(|origin| url.strip_prefix(origin))
        .and_then(|rest| rest.strip_prefix('/'))
        .unwrap_or(url);
    Some((path, format!("<a href=\"{href}\">{label}</a>")))
}

pub(super) struct Body {
    pub content: String,
    pub html: String,
    pub uploads: BTreeSet<String>,
}

// Do not interpret realm RE2 patterns with a different regex engine.
// For a mandatory literal prefix, a missing punctuation mark proves
// there can be no match. Neither inline placeholders nor our escapes
// introduce these marks. An alternation could bypass the whole prefix.
fn excludes_linkifier(pattern: &str, content: &str) -> bool {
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
    (required.contains('#') && !content.contains('#'))
        || (required.contains('-') && !content.contains('-'))
}

impl Body {
    pub fn unaffected_by(&self, pattern: &str) -> bool {
        excludes_linkifier(pattern, &self.content)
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
        Self::render(content, realm_url)
    }

    pub fn render(content: String, realm_url: Option<&str>) -> Option<Self> {
        let mut html = String::new();
        let mut uploads = BTreeSet::new();
        let mut paragraph = false;
        for line in content.split('\n') {
            if line.is_empty() {
                if paragraph {
                    html.push_str("</p>\n");
                    paragraph = false;
                }
                continue;
            }
            html.push_str(if paragraph { "<br>\n" } else { "<p>" });
            paragraph = true;
            inline(&mut html, &mut uploads, line, realm_url)?;
        }
        html.push_str("</p>");
        Some(Self {
            content,
            html,
            uploads,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_skips_linkifiers_when_a_required_marker_is_absent() {
        for pattern in [
            "#D(?P<id>[0-9]+)",
            "zulip-(?P<repo>[a-zA-Z-_0-9]+)#(?P<id>[0-9]{2,8})",
        ] {
            assert!(excludes_linkifier(pattern, "hello"));
            assert!(!excludes_linkifier(pattern, "zulip-chat#123"));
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
            assert!(!excludes_linkifier(pattern, "abc"), "{pattern}");
        }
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
    fn only_embeds_safe_local_document_urls() {
        let valid = Body::parse("[report](/user_uploads/1/a/report.pdf)", 500).unwrap();
        assert!(valid.uploads.contains("1/a/report.pdf"));
        for content in [
            "[doc](/user_uploads/a.txt?download=a.txt)",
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
    fn only_renders_unambiguous_paragraphs() {
        assert_eq!(
            render("سلام **دنیا**."),
            Some("<p>سلام <strong>دنیا</strong>.</p>".into())
        );
        assert_eq!(render("An *edit*"), Some("<p>An <em>edit</em></p>".into()));
        assert_eq!(render("~~later~~"), Some("<p><del>later</del></p>".into()));
        for text in [
            "<script>",
            "a.b",
            "# heading",
            "* item",
            "[file](/user_uploads/x)",
            "a\n# b",
            "`hello` <b>",
            "```code",
            "`a``b`",
            "a &amp; b",
            "۱. مثال",
            "1. example",
            "> example",
            "text ![image](/user_uploads/1/a.txt)",
            "[doc](/user_uploads/1/a.txt) <script>",
            "@**Me**",
            "**a *b***",
            ":smile:",
            "😀",
        ] {
            assert!(render(text).is_none(), "{text}");
        }
    }
}
