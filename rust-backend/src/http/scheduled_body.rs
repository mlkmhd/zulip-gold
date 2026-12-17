use std::collections::BTreeSet;

use crate::{
    draft_text::normalize_body, markdown_code::escape_code, markdown_emphasis::find_emphasis,
    markdown_upload::local_upload_path,
};

// Inline text with no links, HTML, emoji, mentions, attachments or block syntax.
// Only interpolate text that cannot introduce HTML or additional inline syntax.
fn plain(text: &str) -> bool {
    text.chars().all(|ch| {
        ch.is_ascii_alphanumeric()
            || matches!(ch, ' ' | ',' | '!' | '?' | '\'' | '،' | '؟' | '\u{200c}')
            || (('\u{0600}'..='\u{06ff}').contains(&ch) && ch.is_alphabetic())
    })
}

fn inline(content: &str) -> Option<String> {
    let (body, punctuation) = content
        .strip_suffix('.')
        .map_or((content, ""), |s| (s, "."));
    if body.is_empty() || body.starts_with(' ') {
        return None;
    }
    if plain(body) {
        return Some(content.to_owned());
    }
    // A single code span outside any other markup. Only the code may
    // contain HTML metacharacters, which must be escaped as literal text.
    if let Some((before, rest)) = body.split_once('`') {
        let (code, after) = rest.split_once('`')?;
        if code.is_empty() || code.chars().any(char::is_control) || !plain(before) || !plain(after)
        {
            return None;
        }
        return Some(format!(
            "{before}<code>{}</code>{after}{punctuation}",
            escape_code(code)
        ));
    }
    for tag in ["strong", "em", "del"] {
        let Some(span) = find_emphasis(body, tag) else {
            continue;
        };
        if plain(span.before)
            && plain(span.text)
            && plain(span.after)
            && !span.text.starts_with(' ')
            && !span.text.ends_with(' ')
            && (span.before.is_empty() || span.before.ends_with(' '))
            && (span.after.is_empty() || span.after.starts_with(' '))
        {
            return Some(format!(
                "{}<{tag}>{}</{tag}>{}{punctuation}",
                span.before, span.text, span.after
            ));
        }
    }
    None
}

fn document(content: &str) -> Option<(&str, String)> {
    let (label, url) = content
        .strip_prefix('[')?
        .strip_suffix(')')?
        .split_once("](")?;
    // Restrict uploads to simple, local document links without previews.
    let path = local_upload_path(url, None)?;
    if url.strip_prefix("/user_uploads/") != Some(path)
        || !path.is_ascii()
        || path.contains('%')
        || !(path.ends_with(".txt") || path.ends_with(".pdf"))
        || label.trim().is_empty()
        || label.trim() != label
        || !label
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b' ' | b'.' | b'-'))
    {
        return None;
    }
    Some((path, format!("<a href=\"{url}\">{label}</a>")))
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

    pub fn parse(raw: &str, max_length: usize) -> Option<Self> {
        let content = normalize_body(raw, max_length).ok()?.into_owned();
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
            if let Some((path, link)) = document(line) {
                html.push_str(&link);
                uploads.insert(path.to_owned());
                // Bound sequential attachment lookups on the shared writer.
                if uploads.len() > 16 {
                    return None;
                }
            } else {
                html.push_str(&inline(line)?);
            }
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
            "`a` `b`",
            "a & b",
            "@**Me**",
            "**a *b***",
            ":smile:",
            "😀",
        ] {
            assert!(render(text).is_none(), "{text}");
        }
    }
}
