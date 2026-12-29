//! Literal Slack-import display assembly over Python-prepared fields.

use std::collections::HashMap;

use crate::python_content_truncation::truncate_prepared_content;
use crate::python_text_bytes::{
    is_python_space, join_exact_python_strings, python_string_bytes, python_string_from_bytes,
};
use crate::slack_markup;
use pyo3::prelude::*;
use pyo3::types::{PyBool, PyDict, PyInt, PyList, PyString, PyTuple};

#[pyfunction]
pub(crate) fn prepare_slack_message_blocks(source: &str) -> Option<Vec<String>> {
    slack_markup::prepare_blocks(source)
}

#[pyfunction]
pub(crate) fn prepare_slack_message_attachments(source: &str) -> Option<Vec<String>> {
    slack_markup::prepare_attachments(source)
}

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

#[pyfunction]
pub(crate) fn replace_prepared_slack_workspace_mentions<'py>(
    text: &Bound<'py, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let text = text.cast_exact::<PyString>().ok()?;
    let bytes = python_string_bytes(text)?;
    match slack_markup::replace_workspace_mentions(&bytes) {
        Some(result) => python_string_from_bytes(text.py(), &result),
        None => Some(text.clone()),
    }
}

fn convert_slack_markup<'py>(
    original: &Bound<'py, PyString>,
    source: &str,
    classify: impl FnMut(char, bool) -> PyResult<bool>,
) -> PyResult<Bound<'py, PyString>> {
    Ok(match slack_markup::format(source, classify)? {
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

#[pyfunction]
pub(crate) fn prepare_slack_thread_key(
    message: &Bound<'_, PyAny>,
    parents: &Bound<'_, PyAny>,
) -> PyResult<Option<String>> {
    let (Ok(message), Ok(parents)) = (
        message.cast_exact::<PyDict>(),
        parents.cast_exact::<PyDict>(),
    ) else {
        return Ok(None);
    };
    let Some(thread) = message.get_item("thread_ts")? else {
        return Ok(None);
    };
    let Ok(thread) = thread.cast_exact::<PyString>() else {
        return Ok(None);
    };
    let Ok(thread_id) = thread.to_str() else {
        return Ok(None);
    };
    let broadcast = match message.get_item("subtype")? {
        None => false,
        Some(value) if value.is_none() || value.cast_exact::<PyBool>().is_ok() => false,
        Some(value) => {
            let Ok(value) = value.cast_exact::<PyString>() else {
                return Ok(None);
            };
            let Ok(value) = value.to_str() else {
                return Ok(None);
            };
            value == "thread_broadcast"
        }
    };
    let parent = match message.get_item("ts")? {
        None => false,
        Some(value) => {
            let Ok(value) = value.cast_exact::<PyString>() else {
                return Ok(None);
            };
            let Ok(value) = value.to_str() else {
                return Ok(None);
            };
            value == thread_id
        }
    };
    let mut cache_parent = false;
    let owner = if broadcast {
        match message.get_item("root")? {
            Some(root) => {
                let Ok(root) = root.cast_exact::<PyDict>() else {
                    return Ok(None);
                };
                thread_owner(root, "user")?
            }
            None => None,
        }
    } else if parent {
        let owner = thread_owner(message, "user")?;
        cache_parent = owner.is_some();
        owner
    } else {
        thread_owner(message, "parent_user_id")?
    };
    let owner = match owner {
        Some(owner) => Some(owner),
        None => parents.get_item(thread)?,
    };
    let Some(owner) = owner else {
        return Ok(None);
    };
    let Ok(owner) = owner.cast_exact::<PyString>() else {
        return Ok(None);
    };
    let Ok(user) = owner.to_str() else {
        return Ok(None);
    };
    if cache_parent {
        parents.set_item(thread, owner)?;
    }
    Ok(Some(format!("{thread_id}-{user}")))
}

fn thread_owner<'py>(
    message: &Bound<'py, PyDict>,
    key: &str,
) -> PyResult<Option<Bound<'py, PyAny>>> {
    if let Some(owner) = message.get_item(key)? {
        return Ok(Some(owner));
    }
    message.get_item("bot_id")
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
