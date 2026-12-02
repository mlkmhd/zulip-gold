//! Display-only cosmetics for prepared migration diagnostic values.

use crate::python_text_bytes::{python_string_bytes, python_string_from_bytes};
use pyo3::prelude::*;
use pyo3::types::{PyInt, PyString};

#[pyfunction]
pub(crate) fn strip_migration_display_sgr<'py>(
    py: Python<'py>,
    value: &Bound<'py, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let value = value.cast_exact::<PyString>().ok()?;
    let text = python_string_bytes(value)?;
    let mut last = 0;
    let mut output = Vec::new();
    for (start, _) in text
        .windows(2)
        .enumerate()
        .filter(|(_, window)| *window == b"\x1b[")
    {
        let mut end = start + 2;
        while text
            .get(end)
            .is_some_and(|b| b.is_ascii_digit() || *b == b';')
        {
            end += 1;
        }
        if text.get(end) == Some(&b'm') {
            output.extend_from_slice(&text[last..start]);
            last = end + 1;
        }
    }
    if last == 0 {
        return Some(value.clone());
    }
    output.extend_from_slice(&text[last..]);
    python_string_from_bytes(py, &output)
}

#[pyfunction]
pub(crate) fn format_migration_display_row<'py>(
    badge: &Bound<'py, PyAny>,
    title: &Bound<'py, PyAny>,
    squashed_count: &Bound<'py, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let badge = badge.cast_exact::<PyString>().ok()?.to_str().ok()?;
    let title = title.cast_exact::<PyString>().ok()?;
    if !matches!(badge, "X" | "-" | " ") {
        return None;
    }
    let count = squashed_count
        .cast_exact::<PyInt>()
        .ok()?
        .extract::<u64>()
        .ok()?;
    let text = python_string_bytes(title)?;
    let mut output = Vec::with_capacity(text.len().checked_add(4)?);
    output.extend_from_slice(&[b'[', *badge.as_bytes().first()?, b']', b' ']);
    output.extend_from_slice(&text);
    if count != 0 {
        output.extend_from_slice(format!(" ({count} squashed migrations)").as_bytes());
    }
    python_string_from_bytes(title.py(), &output)
}

/// Render only a row already selected by the Django migration graph.
#[pyfunction]
pub(crate) fn render_prepared_migration_status_row<'py>(
    key: &Bound<'py, PyAny>,
    nodes: &Bound<'py, PyAny>,
    applied: &Bound<'py, PyAny>,
    recorded: &Bound<'py, PyAny>,
) -> PyResult<Option<Bound<'py, PyString>>> {
    let py = key.py();
    let title = key.get_item(1)?;
    if title.cast_exact::<PyString>().is_err() {
        return Ok(None);
    }
    let replaces = nodes.get_item(key)?.getattr("replaces")?;
    let count = if replaces.is_truthy()? {
        replaces.len()?
    } else {
        0
    };
    let badge = if !applied.call_method1("get", (key,))?.is_truthy()? {
        " "
    } else if recorded.contains(key)? {
        "X"
    } else {
        "-"
    };
    let badge = PyString::new(py, badge);
    let count = PyInt::new(py, count);
    Ok(format_migration_display_row(
        badge.as_any(),
        &title,
        count.as_any(),
    ))
}

/// Format the already selected fields of the management command's summary row.
#[pyfunction]
pub(crate) fn format_prepared_realm_summary(
    id: &Bound<'_, PyAny>,
    string_id: &Bound<'_, PyAny>,
    name: &Bound<'_, PyAny>,
    domain: &Bound<'_, PyAny>,
) -> Option<String> {
    let owned_id;
    let id = if let Ok(value) = id.cast_exact::<PyInt>() {
        owned_id = value.str().ok()?;
        owned_id.to_str().ok()?
    } else {
        id.cast_exact::<PyString>().ok()?.to_str().ok()?
    };
    let string_id = string_id.cast_exact::<PyString>().ok()?.to_str().ok()?;
    let name = name.cast_exact::<PyString>().ok()?.to_str().ok()?;
    let domain = domain.cast_exact::<PyString>().ok()?.to_str().ok()?;
    Some(format!("{id:<5} {string_id:<20} {name:<30} {domain:<50}"))
}

/// Leave value conversion to Python for dynamic configuration-field types.
#[pyfunction]
pub(crate) fn format_prepared_realm_setting(
    key: &Bound<'_, PyAny>,
    rendered_value: &Bound<'_, PyAny>,
) -> Option<String> {
    let key = key.cast_exact::<PyString>().ok()?.to_str().ok()?;
    let rendered_value = rendered_value
        .cast_exact::<PyString>()
        .ok()?
        .to_str()
        .ok()?;
    Some(format!("{key:<40} {rendered_value}"))
}
