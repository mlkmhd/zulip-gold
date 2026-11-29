//! Literal Slack-import display assembly over Python-prepared fields.

use std::borrow::Cow;
use std::collections::HashMap;

use crate::python_text_bytes::{
    join_exact_python_strings, python_string_bytes, python_string_from_bytes,
};
use pyo3::prelude::*;
use pyo3::types::{PyList, PyString, PyTuple};

fn table_cell<'a>(value: &'a Bound<'_, PyAny>) -> Option<Cow<'a, [u8]>> {
    let text = python_string_bytes(value.cast_exact::<PyString>().ok()?)?;
    // These are inputs the host has already cleaned. Do not clean or
    // reinterpret them here.
    (!text.iter().any(|&byte| matches!(byte, b'\n' | b'|'))).then_some(text)
}

#[pyfunction]
pub(crate) fn assemble_prepared_slack_section_table<'py>(
    fields: &Bound<'py, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let fields = fields.cast_exact::<PyList>().ok()?;
    let py = fields.py();
    let mut fields = fields.iter();
    let mut output = b"| | |\n|-|-|\n".to_vec();
    while let Some(left_value) = fields.next() {
        let left = table_cell(&left_value)?;
        let right_value = fields.next();
        let right = if let Some(value) = &right_value {
            table_cell(value)?
        } else {
            Cow::Borrowed(&b""[..])
        };
        output.extend_from_slice(b"| ");
        output.extend_from_slice(&left);
        output.extend_from_slice(b" | ");
        output.extend_from_slice(&right);
        output.extend_from_slice(b" |\n");
    }
    python_string_from_bytes(py, &output)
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
