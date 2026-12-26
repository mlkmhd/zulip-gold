use std::collections::BTreeMap;

use tokio_postgres::{Error, Transaction};

use crate::{markdown_alerts::AlertWordMatcher, markdown_lists, markdown_whitespace};

pub(super) async fn matching_recipients(
    tx: &Transaction<'_>,
    audience: &[i32],
    content: &str,
) -> Result<Option<Vec<i32>>, Error> {
    let rows = tx
        .query(
            "SELECT user_profile_id, word FROM zulip.zerver_alertword
         WHERE user_profile_id = ANY($1::integer[])",
            &[&audience],
        )
        .await?;
    if rows.is_empty() {
        return Ok(Some(Vec::new()));
    }
    let Some(text) = preprocess(content) else {
        // Fenced block expansion inserts boundaries and replaces code with
        // placeholders. An absent plain term cannot start matching after
        // those changes, even when it is part of a phrase. Control markers
        // can join words when stripped.
        if content.contains(['\0', '\x02', '\x03']) {
            return Ok(None);
        }
        let lower = content.to_lowercase();
        for row in &rows {
            let word: &str = row.try_get("word")?;
            if might_match_unprocessed(word, &lower) {
                return Ok(None);
            }
        }
        return Ok(Some(Vec::new()));
    };
    let mut recipients: BTreeMap<i32, Vec<Vec<u8>>> = BTreeMap::new();
    for row in rows {
        let word: &str = row.try_get("word")?;
        if word.is_empty() || !word.is_ascii() {
            return Ok(None);
        }
        recipients
            .entry(row.try_get("user_profile_id")?)
            .or_default()
            .push(word.as_bytes().to_ascii_lowercase());
    }
    let Ok(matcher) = AlertWordMatcher::new(recipients.into_iter().collect()) else {
        return Ok(None);
    };
    let mut matched: Vec<_> = matcher.match_user_ids(&text).into_iter().collect();
    matched.sort_unstable();
    Ok(Some(matched))
}

fn might_match_unprocessed(word: &str, lower: &str) -> bool {
    if !word
        .bytes()
        .all(|byte| byte.is_ascii_alphabetic() || byte == b' ')
    {
        return true;
    }
    let mut terms = word.split(' ').filter(|term| !term.is_empty()).peekable();
    terms.peek().is_none() || terms.all(|term| lower.contains(&term.to_ascii_lowercase()))
}

fn preprocess(content: &str) -> Option<Vec<u8>> {
    // Django scans after hanging list separators, whitespace normalization
    // and fenced blocks, and before it processes inline Markdown.
    if !content.is_ascii() || content.contains("```") || content.contains("~~~") {
        return None;
    }
    let lines: Vec<_> = content.split('\n').collect();
    let separators = markdown_lists::separator_positions(&lines)?;
    let mut prepared = Vec::with_capacity(lines.len() + separators.len());
    let mut previous = 0;
    for next in separators {
        prepared.extend_from_slice(&lines[previous..next]);
        prepared.push("");
        previous = next;
    }
    prepared.extend_from_slice(&lines[previous..]);
    let expanded =
        markdown_whitespace::normalize_joined_whitespace(prepared.join("\n").as_bytes(), 4);
    let mut lower = Vec::with_capacity(expanded.len());
    for (index, line) in markdown_whitespace::normalized_lines(&expanded).enumerate() {
        if index != 0 {
            lower.push(b'\n');
        }
        lower.extend(line.iter().map(u8::to_ascii_lowercase));
    }
    Some(lower)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skips_only_alert_words_with_an_absent_plain_term_in_unprocessed_content() {
        let lower = "a native reminder in a ```quote block";
        assert!(!might_match_unprocessed("Native snapshot", lower));
        assert!(!might_match_unprocessed("event snapshot marker", lower));
        assert!(might_match_unprocessed("NATIVE reminder", lower));
        assert!(might_match_unprocessed("reminder native", lower));
        assert!(might_match_unprocessed("  ", lower));
        assert!(might_match_unprocessed("snapshot-marker", lower));
        assert!(might_match_unprocessed("snapshot\tmarker", lower));
        assert!(might_match_unprocessed("سلام", lower));
    }
}
