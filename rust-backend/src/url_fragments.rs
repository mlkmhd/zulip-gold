const HEX: &[u8; 16] = b"0123456789ABCDEF";

#[cfg(feature = "python")]
pub(crate) fn encode_oauth_authorization_query(parameters: &[(String, String)]) -> String {
    let mut query = String::new();
    for (name, value) in parameters {
        if !query.is_empty() {
            query.push('&');
        }
        push_form_component(&mut query, name);
        query.push('=');
        push_form_component(&mut query, value);
    }
    query
}

#[cfg(feature = "python")]
fn push_form_component(query: &mut String, value: &str) {
    for byte in value.bytes() {
        match byte {
            b' ' => query.push('+'),
            byte if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') => {
                query.push(char::from(byte));
            }
            byte => {
                query.push('%');
                query.push(char::from(HEX[usize::from(byte >> 4)]));
                query.push(char::from(HEX[usize::from(byte & 0xF)]));
            }
        }
    }
}

pub(crate) fn encode_hash_component(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'~') {
            encoded.push(char::from(byte));
        } else {
            encoded.push('.');
            encoded.push(char::from(HEX[usize::from(byte >> 4)]));
            encoded.push(char::from(HEX[usize::from(byte & 0xF)]));
        }
    }
    encoded
}

#[cfg(any(
    feature = "http",
    feature = "native-email-worker",
    feature = "python",
    test
))]
pub(crate) fn encode_channel(channel_id: i64, channel_name: &str, with_operator: bool) -> String {
    let encoded_name = encode_hash_component(&channel_name.replace(' ', "-"));
    let operator = if with_operator { "channel/" } else { "" };
    format!("{operator}{channel_id}-{encoded_name}")
}

#[cfg(any(
    feature = "http",
    feature = "native-email-worker",
    feature = "python",
    test
))]
pub(crate) fn format_sorted_user_ids(user_ids: &mut [i64]) -> String {
    user_ids.sort_unstable();
    user_ids
        .iter()
        .map(i64::to_string)
        .collect::<Vec<_>>()
        .join(",")
}

#[cfg(any(
    feature = "http",
    feature = "native-email-worker",
    feature = "python",
    test
))]
pub(crate) fn encode_user_ids(mut user_ids: Vec<i64>, with_operator: bool) -> String {
    let mut slug = format_sorted_user_ids(&mut user_ids);
    if user_ids.len() >= 3 {
        slug.push_str("-group");
    }
    if with_operator {
        slug.insert_str(0, "dm/");
    }
    slug
}

#[cfg(any(feature = "python", test))]
pub(crate) fn parse_recipient_slug(slug: &str) -> Option<(Vec<i64>, &str)> {
    let (ids, suffix) = slug.split_once('-')?;
    let ids = ids
        .split(',')
        .map(|id| {
            // Decline noncanonical spelling and larger integers so Python
            // keeps its Unicode, sign and maximum-digit parsing behavior.
            if id.is_empty() || id.len() > 19 || !id.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            id.parse().ok()
        })
        .collect::<Option<Vec<i64>>>()?;
    Some((ids, suffix))
}

#[cfg(any(feature = "native-email-worker", feature = "python", test))]
pub(crate) fn decode_hash_component_valid_utf8(input: &str) -> Option<String> {
    fn digit(value: u8) -> Option<u8> {
        match value {
            b'0'..=b'9' => Some(value - b'0'),
            b'a'..=b'f' => Some(value - b'a' + 10),
            b'A'..=b'F' => Some(value - b'A' + 10),
            _ => None,
        }
    }

    let mut rest = input.as_bytes();
    let mut output = Vec::with_capacity(rest.len());
    while let Some((value, next)) = rest.split_first() {
        if matches!(value, b'.' | b'%') {
            let ([high, low], tail) = next.split_first_chunk::<2>()?;
            output.push(digit(*high)? * 16 + digit(*low)?);
            rest = tail;
        } else {
            output.push(*value);
            rest = next;
        }
    }
    // Leave replacement characters for malformed UTF-8 to urllib.parse.
    String::from_utf8(output).ok()
}

#[cfg(any(feature = "python", test))]
pub(crate) fn encode_user_slug_ascii(
    full_name: &str,
    user_id: i64,
    with_operator: bool,
) -> Option<String> {
    if !full_name.is_ascii() {
        return None;
    }
    let name = full_name.trim_matches(|ch| matches!(ch, '\u{09}'..='\u{0d}' | '\u{1c}'..=' '));
    let mut slug = String::new();
    if with_operator {
        slug.push_str("dm/");
    }
    slug.push_str(&user_id.to_string());
    slug.push('-');
    let mut replacing = false;
    for ch in name.chars() {
        if ch.is_ascii_control() || matches!(ch, ' ' | '"' | '%' | '/' | '<' | '>' | '\u{60}') {
            if !replacing {
                slug.push('-');
            }
            replacing = true;
        } else {
            slug.push(ch);
            replacing = false;
        }
    }
    Some(slug)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "python")]
    #[test]
    fn encodes_oauth_parameters_in_provider_order() {
        let parameters = [
            ("state".to_owned(), "fixture-123".to_owned()),
            ("hint".to_owned(), "a+b ~* سلام".to_owned()),
            ("scope".to_owned(), String::new()),
        ];
        assert_eq!(
            encode_oauth_authorization_query(&parameters),
            "state=fixture-123&hint=a%2Bb+~%2A+%D8%B3%D9%84%D8%A7%D9%85&scope="
        );
    }

    #[test]
    fn formats_group_members_without_slug_decorations() {
        assert_eq!(format_sorted_user_ids(&mut [31, 12, 31, -3]), "-3,12,31,31");
        assert_eq!(format_sorted_user_ids(&mut []), "");
        assert_eq!(encode_user_ids(vec![31, 12, 31], true), "dm/12,31,31-group");
    }

    #[test]
    fn encodes_dot_escapes_and_utf8_bytes() {
        assert_eq!(
            encode_hash_component("ABC xyz-_.~%/() سلام"),
            "ABC.20xyz-_.2E~.25.2F.28.29.20.D8.B3.D9.84.D8.A7.D9.85"
        );
        assert_eq!(encode_hash_component(""), "");
    }

    #[test]
    fn encodes_channel_ascii_spaces_but_not_other_whitespace_as_dashes() {
        assert_eq!(
            encode_channel(-9, "A  B.\u{a0}", true),
            "channel/-9-A--B.2E.C2.A0"
        );
        assert_eq!(encode_channel(0, "", false), "0-");
    }

    #[test]
    fn decodes_canonical_recipient_slugs_without_sorting_or_modifying_the_label() {
        assert_eq!(
            parse_recipient_slug("1,08,1-سلام-a"),
            Some((vec![1, 8, 1], "سلام-a"))
        );
        assert_eq!(parse_recipient_slug("0-"), Some((vec![0], "")));
        assert_eq!(parse_recipient_slug("9223372036854775808-channel"), None);
        assert_eq!(parse_recipient_slug("a-legacy"), None);
    }

    #[test]
    fn decodes_mixed_fragment_escapes_without_redecoding() {
        assert_eq!(
            decode_hash_component_valid_utf8("فارسی.20%2E.2520"),
            Some("فارسی .%20".to_owned())
        );
        assert_eq!(decode_hash_component_valid_utf8(".FF"), None);
        assert_eq!(decode_hash_component_valid_utf8(".x3"), None);
    }

    #[test]
    fn formats_ascii_user_slug_and_declines_other_unicode() {
        assert_eq!(
            encode_user_slug_ascii("\tA%/  B\x1f", -1, true).as_deref(),
            Some("dm/-1-A-B")
        );
        assert_eq!(
            encode_user_slug_ascii("A--B", 2, false).as_deref(),
            Some("2-A--B")
        );
        assert_eq!(encode_user_slug_ascii("آرش", 2, false), None);
    }

    #[test]
    fn sorts_all_ids_and_keeps_duplicate_ids() {
        assert_eq!(encode_user_ids(vec![10, 2, 2], true), "dm/2,2,10-group");
        assert_eq!(encode_user_ids(vec![10, 2], false), "2,10");
        assert_eq!(encode_user_ids(vec![10], false), "10");
    }
}
