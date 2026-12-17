use crate::{
    draft_text::normalize_body, markdown_emphasis::find_emphasis,
    markdown_upload::local_upload_path,
};

// A paragraph with no links, HTML, emoji, mentions, attachments or block syntax.
// Only interpolate text that cannot introduce HTML or additional inline syntax.
fn plain(text: &str) -> bool {
    text.chars().all(|ch| {
        ch.is_ascii_alphanumeric()
            || matches!(ch, ' ' | ',' | '!' | '?' | '\'' | '،' | '؟' | '\u{200c}')
            || (('\u{0600}'..='\u{06ff}').contains(&ch) && ch.is_alphabetic())
    })
}

fn render(content: &str) -> Option<String> {
    let (body, punctuation) = content
        .strip_suffix('.')
        .map_or((content, ""), |s| (s, "."));
    if body.is_empty() || body.starts_with(' ') {
        return None;
    }
    if plain(body) {
        return Some(format!("<p>{content}</p>"));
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
                "<p>{}<{tag}>{}</{tag}>{}{punctuation}</p>",
                span.before, span.text, span.after
            ));
        }
    }
    None
}

pub(super) struct Body {
    pub content: String,
    pub html: String,
    pub upload: Option<String>,
}

impl Body {
    pub fn parse(raw: &str, max_length: usize) -> Option<Self> {
        let content = normalize_body(raw, max_length).ok()?.into_owned();
        if let Some(html) = render(&content) {
            return Some(Self {
                content,
                html,
                upload: None,
            });
        }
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
        let html = format!("<p><a href=\"{url}\">{label}</a></p>");
        let upload = Some(path.to_owned());
        Some(Self {
            content,
            html,
            upload,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_embeds_safe_local_document_urls() {
        let valid = Body::parse("[report](/user_uploads/1/a/report.pdf)", 500).unwrap();
        assert_eq!(valid.upload.as_deref(), Some("1/a/report.pdf"));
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
            "a\nb",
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
