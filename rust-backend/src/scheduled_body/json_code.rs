//! Render plain JSON code fences with Zulip's existing Pygments token classes.

use crate::markdown_code::escape_code;

pub(super) fn highlight(source: &str) -> Option<String> {
    // Only valid JSON uses this path. Pygments also highlights JSON-like
    // snippets with comments, incomplete literals and other syntax extensions.
    let _: serde_json::Value = serde_json::from_str(source).ok()?;
    let mut html = String::from(
        "<div class=\"codehilite\" data-code-language=\"JSON\"><pre><span></span><code>",
    );
    let mut rest = source;
    while let Some(&first) = rest.as_bytes().first() {
        if first == b'\n' {
            html.push('\n');
            rest = &rest[1..];
            continue;
        }
        let (class, length) = match first {
            b' ' | b'\t' | b'\r' => ("w", run(rest, |byte| matches!(byte, b' ' | b'\t' | b'\r'))),
            b'{' | b'}' | b'[' | b']' | b',' | b':' => {
                ("p", run(rest, |byte| b"{}[],:".contains(&byte)))
            }
            b'"' => {
                let length = string_length(rest)?;
                let key = rest[length..]
                    .trim_start_matches([' ', '\t', '\r', '\n'])
                    .starts_with(':');
                (if key { "nt" } else { "s2" }, length)
            }
            b't' | b'n' => ("kc", 4),
            b'f' => ("kc", 5),
            b'-' | b'0'..=b'9' => {
                let length = run(rest, |byte| {
                    byte.is_ascii_digit() || b".+-eE".contains(&byte)
                });
                (
                    if rest[..length].contains(['.', 'e', 'E']) {
                        "mf"
                    } else {
                        "mi"
                    },
                    length,
                )
            }
            _ => return None,
        };
        let (token, remaining) = rest.split_at(length);
        html.push_str("<span class=\"");
        html.push_str(class);
        html.push_str("\">");
        html.push_str(&escape_code(token));
        html.push_str("</span>");
        rest = remaining;
    }
    html.push_str("\n</code></pre></div>");
    Some(html)
}

fn run(source: &str, accepts: impl Fn(u8) -> bool) -> usize {
    source.bytes().take_while(|&byte| accepts(byte)).count()
}

fn string_length(source: &str) -> Option<usize> {
    let mut bytes = source.bytes().enumerate().skip(1);
    while let Some((index, byte)) = bytes.next() {
        match byte {
            b'"' => return Some(index + 1),
            b'\\' => {
                bytes.next()?;
            }
            _ => {}
        }
    }
    None
}
