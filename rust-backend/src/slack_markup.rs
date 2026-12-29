//! Formatting shared by the Slack converter and the Python extension.

use std::sync::LazyLock;

use aho_corasick::AhoCorasick;

static SLACK_WORKSPACE_MENTIONS: LazyLock<AhoCorasick> = LazyLock::new(|| {
    AhoCorasick::new(["<!everyone>", "<!channel>", "<!here>"])
        .expect("the fixed Slack mention patterns are valid")
});

pub(crate) fn replace_workspace_mentions(source: &[u8]) -> Option<Vec<u8>> {
    SLACK_WORKSPACE_MENTIONS
        .is_match(source)
        .then(|| SLACK_WORKSPACE_MENTIONS.replace_all_bytes(source, &[b"@**all**"; 3]))
}

fn ascii_slack_boundary(ch: u8, marker: u8, excluded_brackets: &[u8]) -> bool {
    ch == b' '
        || (ch.is_ascii_punctuation()
            && ch != marker
            && !b"`@\\".contains(&ch)
            && !excluded_brackets.contains(&ch))
}

/// Preserve the left capture but do not let a later match consume an
/// already-used delimiter. The right lookahead does not consume a character.
fn render_slack_markup_pass<E>(
    text: &str,
    marker: char,
    replacement: &str,
    classify: &mut impl FnMut(char, bool) -> Result<bool, E>,
) -> Result<Option<String>, E> {
    let mut marks = text.match_indices(marker).peekable();
    let mut retained = 0;
    let mut rendered = None;
    let mut boundary = |ch: char, left| {
        if ch.is_ascii() {
            let exclusions = if left { b")]}" } else { b"([{" };
            Ok(ascii_slack_boundary(ch as u8, marker as u8, exclusions))
        } else {
            classify(ch, left)
        }
    };
    while let Some((open, _)) = marks.next() {
        let Some(&(close, _)) = marks.peek() else {
            break;
        };
        if close == open + 1 {
            continue;
        }
        if let Some(left) = text[..open].chars().next_back()
            && left != '\n'
            && (open - left.len_utf8() < retained || !boundary(left, true)?)
        {
            continue;
        }
        if let Some(right) = text[close + 1..].chars().next()
            && right != '\n'
            && !boundary(right, false)?
        {
            continue;
        }
        let output = rendered.get_or_insert_with(|| String::with_capacity(text.len()));
        output.push_str(&text[retained..open]);
        output.push_str(replacement);
        output.push_str(&text[open + 1..close]);
        output.push_str(replacement);
        retained = close + 1;
        marks.next();
    }
    Ok(rendered.map(|mut output| {
        output.push_str(&text[retained..]);
        output
    }))
}

pub(crate) fn format<E>(
    source: &str,
    mut classify: impl FnMut(char, bool) -> Result<bool, E>,
) -> Result<Option<String>, E> {
    let mut rendered = None;
    for (marker, replacement) in [('*', "**"), ('~', "~~"), ('_', "*")] {
        if let Some(output) = render_slack_markup_pass(
            rendered.as_deref().unwrap_or(source),
            marker,
            replacement,
            &mut classify,
        )? {
            rendered = Some(output);
        }
    }
    Ok(rendered)
}

mod blocks;
mod native;
pub use blocks::{prepare_attachments, prepare_blocks};
#[cfg(feature = "python")]
pub(crate) use native::DisplayContext;
#[cfg(feature = "database-admin")]
pub use native::{DisplayRequest, DisplayResponse};
