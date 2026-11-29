//! Literal Slack-import display assembly over Python-prepared fields.

use std::borrow::Cow;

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

/// Match the ASCII subset of Slack's multiline formatting expressions. Keep
/// the consumed left delimiter and do not consume the right lookahead.
fn render_ascii_slack_markup_pass(text: &str, marker: u8, replacement: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut cursor = 0;
    let mut retained = 0;
    let mut rendered = None;
    while cursor < bytes.len() {
        let ch = bytes[cursor];
        let open = if ch == marker && (cursor == 0 || bytes[cursor - 1] == b'\n') {
            cursor
        } else if ascii_slack_boundary(ch, marker, b")]}") && bytes.get(cursor + 1) == Some(&marker)
        {
            cursor + 1
        } else {
            cursor += 1;
            continue;
        };
        let Some(close) = bytes[open + 1..]
            .iter()
            .position(|&ch| ch == marker)
            .map(|offset| open + 1 + offset)
        else {
            break;
        };
        if close == open + 1
            || bytes
                .get(close + 1)
                .is_some_and(|&next| next != b'\n' && !ascii_slack_boundary(next, marker, b"([{"))
        {
            cursor = open + 1;
            continue;
        }
        let output = rendered.get_or_insert_with(|| String::with_capacity(text.len()));
        output.push_str(&text[retained..open]);
        output.push_str(replacement);
        output.push_str(&text[open + 1..close]);
        output.push_str(replacement);
        cursor = close + 1;
        retained = cursor;
    }
    rendered.map(|mut output| {
        output.push_str(&text[retained..]);
        output
    })
}

#[pyfunction]
pub(crate) fn convert_ascii_slack_formatting<'py>(
    text: &Bound<'py, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let exact = text.cast_exact::<PyString>().ok()?;
    let source = exact.to_str().ok()?;
    if !source.is_ascii() {
        return None;
    }
    let mut rendered = None;
    for (marker, replacement) in [(b'*', "**"), (b'~', "~~"), (b'_', "*")] {
        if let Some(output) = render_ascii_slack_markup_pass(
            rendered.as_deref().unwrap_or(source),
            marker,
            replacement,
        ) {
            rendered = Some(output);
        }
    }
    Some(match rendered {
        Some(result) => PyString::new(text.py(), &result),
        None => exact.clone(),
    })
}
