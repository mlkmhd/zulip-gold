//! Render unified and context diffs with Zulip's existing Pygments classes.

use std::sync::LazyLock;

use regex::Regex;

use crate::markdown_code::escape_code;

static ED_RANGE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[0-9](?:,[0-9]+)?[acd][0-9]+(?:,[0-9]+)?$").expect("valid diff range")
});

pub(super) fn highlight(source: &str) -> Option<String> {
    let mut html = String::from(
        "<div class=\"codehilite\" data-code-language=\"Diff\"><pre><span></span><code>",
    );
    for line in source.split('\n') {
        if let Some(context) = line.strip_prefix(' ') {
            html.push_str("<span class=\"w\"> </span>");
            html.push_str(&escape_code(context));
        } else {
            let style = if line.starts_with('!') || line == "---" {
                Some("gs")
            } else if line.starts_with("< ") || line.starts_with('-') {
                Some("gd")
            } else if line.starts_with("> ") || line.starts_with('+') {
                Some("gi")
            } else if line.starts_with('@') || ED_RANGE.is_match(line) {
                Some("gu")
            } else if ["Index", "index", "diff", "="]
                .iter()
                .any(|prefix| line.starts_with(prefix))
            {
                Some("gh")
            } else {
                // An ed-style range can contain a non-ASCII decimal digit.
                if line.starts_with(char::is_numeric) && !line.is_ascii() {
                    return None;
                }
                None
            };
            if let Some(style) = style {
                html.push_str("<span class=\"");
                html.push_str(style);
                html.push_str("\">");
                html.push_str(&escape_code(line));
                html.push_str("</span>");
            } else {
                html.push_str(&escape_code(line));
            }
        }
        html.push('\n');
    }
    html.push_str("</code></pre></div>");
    Some(html)
}
