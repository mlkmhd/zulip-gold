use std::collections::BTreeMap;

use tokio_postgres::{Error, Transaction};

use crate::{markdown_alerts::AlertWordMatcher, markdown_lists, markdown_whitespace};

use super::UnicodeLowercase;

pub(super) async fn matching_recipients(
    tx: &Transaction<'_>,
    audience: &[i32],
    content: &str,
    tables: Option<&UnicodeLowercase>,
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
    let Some(text) = preprocess(content).and_then(|text| lower(&text, tables)) else {
        // Fenced block expansion inserts boundaries and replaces code with
        // placeholders. An absent plain term cannot start matching after
        // those changes, even when it is part of a phrase. Control markers
        // can join words when stripped.
        if content.contains(['\0', '\x02', '\x03']) {
            return Ok(None);
        }
        let lower = lower(content, tables).unwrap_or_else(|| content.to_lowercase());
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
        let Some(word) = lower(word, tables).filter(|word| !word.is_empty()) else {
            return Ok(None);
        };
        recipients
            .entry(row.try_get("user_profile_id")?)
            .or_default()
            .push(word.into_bytes());
    }
    let Ok(matcher) = AlertWordMatcher::new(recipients.into_iter().collect()) else {
        return Ok(None);
    };
    let mut matched: Vec<_> = matcher
        .match_user_ids(text.as_bytes())
        .into_iter()
        .collect();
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

fn lower(value: &str, tables: Option<&UnicodeLowercase>) -> Option<String> {
    if value.is_ascii() {
        Some(value.to_ascii_lowercase())
    } else {
        tables.map(|tables| tables.lower(value))
    }
}

fn preprocess(content: &str) -> Option<String> {
    // Django scans after hanging list separators, whitespace normalization
    // and fenced blocks, and before it processes inline Markdown.
    if content.contains("```") || content.contains("~~~") {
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
    let mut normalized = Vec::with_capacity(expanded.len());
    for (index, line) in markdown_whitespace::normalized_lines(&expanded).enumerate() {
        if index != 0 {
            normalized.push(b'\n');
        }
        normalized.extend_from_slice(line);
    }
    String::from_utf8(normalized).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_unicode_alert_words_after_preprocessing_and_lowercasing() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("staging/native/message-profile-lowercase.json");
        let tables = UnicodeLowercase::load(&path).unwrap();
        let content = preprocess("فهرست\n- پیام (برنامه)\n- AΣ\tfinal").unwrap();
        let text = lower(&content, Some(&tables)).unwrap();
        assert_eq!(text, "فهرست\n\n- پیام (برنامه)\n- aς    final\n\n");
        let matcher = AlertWordMatcher::new(vec![
            (1, vec!["برنامه".as_bytes().to_vec()]),
            (2, vec!["aς".as_bytes().to_vec()]),
            (3, vec![b"gitlab-primary-fixture".to_vec()]),
        ])
        .unwrap();
        assert_eq!(matcher.match_user_ids(text.as_bytes()), [1, 2].into());
    }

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
