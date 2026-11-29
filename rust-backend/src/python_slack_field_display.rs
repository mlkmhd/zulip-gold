//! Literal Slack-import display assembly over Python-prepared fields.

use std::collections::HashMap;
use std::sync::LazyLock;

use aho_corasick::AhoCorasick;

use crate::python_content_truncation::truncate_prepared_content;
use crate::python_text_bytes::{
    is_python_space, join_exact_python_strings, python_string_bytes, python_string_from_bytes,
};
use pyo3::prelude::*;
use pyo3::types::{PyInt, PyList, PyString, PyTuple};

fn push_slack_table_cell(output: &mut Vec<u8>, cell: &Bound<'_, PyAny>, clean: bool) -> Option<()> {
    let text = python_string_bytes(cell.cast_exact::<PyString>().ok()?)?;
    if clean {
        output.extend(text.iter().map(|&byte| match byte {
            b'\n' | b'|' => b' ',
            byte => byte,
        }));
    } else {
        // These inputs were already cleaned by the previous caller.
        if text.iter().any(|&byte| matches!(byte, b'\n' | b'|')) {
            return None;
        }
        output.extend_from_slice(&text);
    }
    Some(())
}

fn slack_section_table<'py>(
    fields: &Bound<'py, PyAny>,
    clean: bool,
) -> Option<Bound<'py, PyString>> {
    let fields = fields.cast_exact::<PyList>().ok()?;
    let py = fields.py();
    let mut fields = fields.iter();
    let mut output = b"| | |\n|-|-|\n".to_vec();
    while let Some(left) = fields.next() {
        output.extend_from_slice(b"| ");
        push_slack_table_cell(&mut output, &left, clean)?;
        output.extend_from_slice(b" | ");
        if let Some(right) = fields.next() {
            push_slack_table_cell(&mut output, &right, clean)?;
        }
        output.extend_from_slice(b" |\n");
    }
    python_string_from_bytes(py, &output)
}

#[pyfunction]
pub(crate) fn assemble_prepared_slack_section_table<'py>(
    fields: &Bound<'py, PyAny>,
) -> Option<Bound<'py, PyString>> {
    slack_section_table(fields, false)
}

#[pyfunction]
pub(crate) fn assemble_raw_slack_section_table<'py>(
    fields: &Bound<'py, PyAny>,
) -> Option<Bound<'py, PyString>> {
    slack_section_table(fields, true)
}

#[pyfunction]
pub(crate) fn join_prepared_slack_attachment_fields<'py>(
    fields: &Bound<'py, PyAny>,
) -> Option<Bound<'py, PyString>> {
    join_exact_python_strings(fields, b"\n")
}

/// Render already validated legacy title/value pairs without changing their contents.
#[pyfunction]
pub(crate) fn render_prepared_slack_attachment_fields<'py>(
    fields: &Bound<'py, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let mut output = Vec::new();
    for (index, row) in fields.cast_exact::<PyList>().ok()?.iter().enumerate() {
        let row = row.cast_exact::<PyTuple>().ok()?;
        if row.len() != 2 {
            return None;
        }
        let title = row.get_item(0).ok()?;
        let value = row.get_item(1).ok()?;
        if title.is_none() && value.is_none() {
            return None;
        }
        if index != 0 {
            output.push(b'\n');
        }
        if !title.is_none() {
            output.push(b'*');
            output.extend_from_slice(&python_string_bytes(title.cast_exact::<PyString>().ok()?)?);
            output.push(b'*');
            if !value.is_none() {
                output.extend_from_slice(b": ");
            }
        }
        if !value.is_none() {
            output.extend_from_slice(&python_string_bytes(value.cast_exact::<PyString>().ok()?)?);
        }
    }
    python_string_from_bytes(fields.py(), &output)
}

static SLACK_WORKSPACE_MENTIONS: LazyLock<AhoCorasick> = LazyLock::new(|| {
    AhoCorasick::new(["<!everyone>", "<!channel>", "<!here>"])
        .expect("the fixed Slack mention patterns are valid")
});

#[pyfunction]
pub(crate) fn replace_prepared_slack_workspace_mentions<'py>(
    text: &Bound<'py, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let text = text.cast_exact::<PyString>().ok()?;
    let bytes = python_string_bytes(text)?;
    if !SLACK_WORKSPACE_MENTIONS.is_match(&bytes) {
        return Some(text.clone());
    }
    // The disjoint tokens cannot overlap, and the replacement cannot
    // create a new token, so a single pass has the original semantics.
    let result = SLACK_WORKSPACE_MENTIONS.replace_all_bytes(&bytes, &[b"@**all**"; 3]);
    python_string_from_bytes(text.py(), &result)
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
fn render_slack_markup_pass(
    text: &str,
    marker: char,
    replacement: &str,
    classify: &mut impl FnMut(char, bool) -> PyResult<bool>,
) -> PyResult<Option<String>> {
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

fn convert_slack_markup<'py>(
    original: &Bound<'py, PyString>,
    source: &str,
    mut classify: impl FnMut(char, bool) -> PyResult<bool>,
) -> PyResult<Bound<'py, PyString>> {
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
    Ok(match rendered {
        Some(result) => PyString::new(original.py(), &result),
        None => original.clone(),
    })
}

#[pyfunction]
pub(crate) fn convert_ascii_slack_formatting<'py>(
    text: &Bound<'py, PyAny>,
) -> PyResult<Option<Bound<'py, PyString>>> {
    let Ok(exact) = text.cast_exact::<PyString>() else {
        return Ok(None);
    };
    let Ok(source) = exact.to_str() else {
        return Ok(None);
    };
    if !source.is_ascii() {
        return Ok(None);
    }
    convert_slack_markup(exact, source, |_, _| Ok(false)).map(Some)
}

#[pyfunction]
pub(crate) fn convert_utf8_slack_formatting<'py>(
    text: &Bound<'py, PyAny>,
    left_fullmatch: &Bound<'py, PyAny>,
    right_fullmatch: &Bound<'py, PyAny>,
) -> PyResult<Option<Bound<'py, PyString>>> {
    let Ok(exact) = text.cast_exact::<PyString>() else {
        return Ok(None);
    };
    let Ok(source) = exact.to_str() else {
        return Ok(None);
    };
    let mut seen = HashMap::new();
    convert_slack_markup(exact, source, |ch, left| {
        if let Some(&result) = seen.get(&(ch, left)) {
            return Ok(result);
        }
        let fullmatch = if left {
            left_fullmatch
        } else {
            right_fullmatch
        };
        let result = !fullmatch.call1((ch,))?.is_none();
        seen.insert((ch, left), result);
        Ok(result)
    })
    .map(Some)
}

/// Format display text only. Callers own URL validation and legacy fallback.
#[pyfunction]
pub(crate) fn format_prepared_slack_block_label<'py>(
    label: &Bound<'py, PyAny>,
    url: &Bound<'py, PyAny>,
    heading: bool,
) -> Option<Bound<'py, PyString>> {
    let label = python_string_bytes(label.cast_exact::<PyString>().ok()?)?;
    let mut output = Vec::new();
    if heading {
        output.extend_from_slice(b"## ");
    }
    if url.is_none() {
        output.extend_from_slice(&label);
    } else {
        let url = python_string_bytes(url.cast_exact::<PyString>().ok()?)?;
        output.push(b'[');
        output.extend_from_slice(&label);
        output.extend_from_slice(b"](");
        output.extend_from_slice(&url);
        output.push(b')');
    }
    python_string_from_bytes(url.py(), &output)
}

#[pyfunction]
pub(crate) fn prepare_slack_thread_topic<'py>(
    date: &Bound<'py, PyAny>,
    content: &Bound<'_, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let date = date.cast_exact::<PyString>().ok()?;
    let date_text = date.to_str().ok()?;
    let message = content.cast_exact::<PyString>().ok()?.to_str().ok()?;
    let mut topic = String::from(date_text);
    for word in message
        .split(is_python_space)
        .filter(|word| !word.is_empty())
    {
        topic.push(' ');
        topic.push_str(word);
    }
    Some(PyString::new(
        date.py(),
        topic.trim_matches(is_python_space),
    ))
}

#[pyfunction]
pub(crate) fn format_prepared_slack_thread_reply<'py>(
    count: &Bound<'py, PyAny>,
    link: &Bound<'_, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let number: i64 = count.cast_exact::<PyInt>().ok()?.extract().ok()?;
    if number < 1 {
        return None;
    }
    let link = python_string_bytes(link.cast_exact::<PyString>().ok()?)?;
    let word = if number == 1 { "reply" } else { "replies" };
    let mut output = format!("\n\n*{number} {word} in ").into_bytes();
    output.extend_from_slice(&link);
    output.push(b'*');
    python_string_from_bytes(count.py(), &output)
}

#[pyfunction]
pub(crate) fn format_prepared_slack_thread_topic<'py>(
    topic: &Bound<'py, PyAny>,
    limit: &Bound<'_, PyAny>,
    collision: &Bound<'_, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let limit: i64 = limit.cast_exact::<PyInt>().ok()?.extract().ok()?;
    let collision: i64 = collision.cast_exact::<PyInt>().ok()?.extract().ok()?;
    let suffix = if collision > 0 {
        format!(" ({})", collision.checked_add(1)?)
    } else {
        String::new()
    };
    let py = topic.py();
    let limit = limit.checked_sub(i64::try_from(suffix.len()).ok()?)?;
    let limit = limit.into_pyobject(py).ok()?;
    let ellipsis = PyString::new(py, "…");
    let prefix = truncate_prepared_content(topic, limit.as_any(), ellipsis.as_any())?;
    if suffix.is_empty() {
        return Some(prefix);
    }
    let mut output = python_string_bytes(&prefix)?.into_owned();
    output.extend_from_slice(suffix.as_bytes());
    python_string_from_bytes(py, &output)
}

#[pyfunction]
pub(crate) fn prepared_slack_blocks_need_raw(pieces: &Bound<'_, PyAny>) -> Option<bool> {
    let pieces = pieces.cast_exact::<PyList>().ok()?;
    let mut need_raw = true;
    for piece in pieces.iter() {
        // Check every entry, including those after a nonempty piece. Python
        // would otherwise still call any later noncanonical entry's hash.
        let piece = piece.cast_exact::<PyString>().ok()?;
        need_raw &= piece.len().ok()? == 0;
    }
    Some(need_raw)
}

#[pyfunction]
pub(crate) fn render_prepared_slack_link_text<'py>(
    text: &Bound<'py, PyAny>,
    matches: &Bound<'_, PyAny>,
) -> Option<(Bound<'py, PyString>, bool)> {
    let text = text.cast_exact::<PyString>().ok()?;
    let matches = matches.cast_exact::<PyList>().ok()?;
    if matches.is_empty() {
        return Some((text.clone(), false));
    }
    if matches.len() > 256 {
        return None;
    }
    let mut output = text.to_str().ok()?.to_owned();
    for row in matches.iter() {
        let row = row.cast_exact::<PyTuple>().ok()?;
        if row.len() != 2 {
            return None;
        }
        let source = row.get_item(0).ok()?.cast_into_exact::<PyString>().ok()?;
        let source = source.to_str().ok()?;
        let body = source.strip_prefix('<')?.strip_suffix('>')?;
        if body.is_empty() {
            return None;
        }
        let prepared = row.get_item(1).ok()?;
        let replacement = if prepared.is_none() {
            body.split_once('|').map_or_else(
                || body.to_owned(),
                |(address, label)| format!("[{label}]({address})"),
            )
        } else {
            prepared
                .cast_exact::<PyString>()
                .ok()?
                .to_str()
                .ok()?
                .to_owned()
        };
        // Replace every exact occurrence in original match order, not just
        // the occurrence at the original match offset (legacy behavior).
        output = output.replace(source, &replacement);
    }
    Some((PyString::new(text.py(), &output), true))
}
