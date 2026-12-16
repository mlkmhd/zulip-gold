//! Content-Type normalization for thumbnail metadata, never file-serving policy.

use super::draft_text::is_python_whitespace;
use super::widget_text::py_lines;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum HeaderError {
    MultipleLines,
    RequiresEmailParser,
}

/// Match EmailMessage.get_content_type for ordinary, unencoded headers.
/// The caller must defer to Python when the email parser could rewrite the
/// header before get_content_type splits it at the first semicolon.
pub(crate) fn bare_content_type(value: &str) -> Result<String, HeaderError> {
    // EmailPolicy checks len(value.splitlines()) > 1, so a single trailing
    // terminator is legal, even after a parameter.
    if py_lines(value).nth(1).is_some() {
        return Err(HeaderError::MultipleLines);
    }
    let (head, params) = value.split_once(';').unwrap_or((value, ""));
    // RFC 2231 continuations and arbitrary codecs can raise exceptions even
    // though get_content_type ultimately discards the parameter values.
    if value.contains("=?") || (params.contains('*') && !simple_utf8_parameter(params)) {
        return Err(HeaderError::RequiresEmailParser);
    }
    let head = head.trim_matches(is_python_whitespace);
    // The reference checks the slash count, not the validity of each token.
    if head.bytes().filter(|&b| b == b'/').count() != 1 {
        return Ok("text/plain".to_owned());
    }
    if head.contains(['"', '\\']) {
        return Err(HeaderError::RequiresEmailParser);
    }
    if head.contains(['(', ')']) {
        let Some((prefix, comment)) = head.strip_suffix(')').and_then(|s| s.split_once('(')) else {
            return Err(HeaderError::RequiresEmailParser);
        };
        if prefix.contains(')') || comment.contains(['(', ')']) {
            return Err(HeaderError::RequiresEmailParser);
        }
    }
    Ok(head.to_lowercase())
}

fn simple_utf8_parameter(params: &str) -> bool {
    let Some((name, value)) = params.trim().split_once("*=") else {
        return false;
    };
    !name.is_empty()
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        && value.split_once("''").is_some_and(|(codec, text)| {
            codec.eq_ignore_ascii_case("utf-8")
                && text
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-%".contains(&b))
        })
}

#[cfg(test)]
mod tests {
    use super::{HeaderError, bare_content_type};

    #[test]
    fn normalizes_the_type_before_parameters() {
        for (input, expected) in [
            ("IMAGE/JPEG; charset=UTF-8", "image/jpeg"),
            ("\timage/TIFF ; name=\"a;b\"", "image/tiff"),
            ("image / PNG", "image / png"),
            ("\u{1f}X/İ\u{a0}", "x/i\u{307}"),
            ("image/png\r\n", "image/png"),
            ("image/", "image/"),
            ("/jpeg", "/jpeg"),
            ("invalid; name=a/b", "text/plain"),
            ("image/jpeg/extra", "text/plain"),
            ("", "text/plain"),
        ] {
            assert_eq!(
                bare_content_type(input).as_deref(),
                Ok(expected),
                "{input:?}"
            );
        }
    }

    #[test]
    fn checks_the_entire_header_for_line_breaks() {
        for separator in [
            "\r", "\n", "\r\n", "\u{b}", "\u{1c}", "\u{85}", "\u{2028}", "\u{2029}",
        ] {
            let input = format!("image/png; a=one{separator}two");
            assert_eq!(bare_content_type(&input), Err(HeaderError::MultipleLines));
        }
    }

    #[test]
    fn defers_header_rewriting_to_the_reference() {
        for input in [
            "x/=?utf-8?q?abc?=",
            "image/png (unfinished",
            "image/(a\\b)",
            "image/jpeg)(",
            "image/jpeg; name*=utf-16''a",
            "image/jpeg; name*=idna''a",
            "image/png; a*0=x; a*1=y",
        ] {
            assert_eq!(
                bare_content_type(input),
                Err(HeaderError::RequiresEmailParser)
            );
        }
    }
}
