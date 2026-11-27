//! Prepared text truncation shared by message previews and compose quotes.

use pyo3::prelude::*;
use pyo3::types::{PyInt, PyString};

use crate::python_text_bytes::{python_string_bytes, python_string_from_bytes};

#[pyfunction]
pub(crate) fn truncate_prepared_content<'py>(
    content: &Bound<'py, PyAny>,
    limit: &Bound<'py, PyAny>,
    suffix: &Bound<'py, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let content = content.cast_exact::<PyString>().ok()?;
    let limit = limit.cast_exact::<PyInt>().ok()?.extract::<i64>().ok()?;
    let suffix = suffix.cast_exact::<PyString>().ok()?;
    let len = content.len().ok()? as i128;
    let limit = i128::from(limit);
    if len <= limit {
        return Some(content.clone());
    }

    let stop = limit - suffix.len().ok()? as i128;
    // Preserve Python's negative slice stops, including suffixes longer than the limit.
    let stop = if stop < 0 { (len + stop).max(0) } else { stop } as usize;
    let content_bytes = python_string_bytes(content)?;
    let suffix_bytes = python_string_bytes(suffix)?;
    // Surrogate-pass UTF-8 still has one leading byte for each Python code point.
    let boundary = content_bytes
        .iter()
        .enumerate()
        .filter(|(_, byte)| **byte & 0xc0 != 0x80)
        .nth(stop)
        .map_or(content_bytes.len(), |(index, _)| index);
    python_string_from_bytes(
        content.py(),
        &[&content_bytes[..boundary], suffix_bytes.as_ref()].concat(),
    )
}
