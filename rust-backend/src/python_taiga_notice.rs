//! Render the checked-in Taiga templates over prepared primitive values.

use pyo3::prelude::*;
use pyo3::types::{PyBool, PyDict, PyString};

use crate::python_text_bytes::{python_string_bytes, python_string_from_bytes};

#[pyfunction]
pub(crate) fn render_prepared_taiga_notice<'py>(
    template: &str,
    values: &Bound<'py, PyDict>,
) -> Option<Bound<'py, PyString>> {
    let mut output = Vec::new();
    let mut remaining = template;
    while let Some((literal, suffix)) = remaining.split_once('{') {
        if literal.contains('}') {
            return None;
        }
        let (key, rest) = suffix.split_once('}')?;
        let mut bytes = key.bytes();
        if !bytes
            .next()
            .is_some_and(|c| c.is_ascii_lowercase() || c == b'_')
            || !bytes.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
        {
            return None;
        }
        output.extend_from_slice(literal.as_bytes());
        let value = values.get_item(key).ok()??;
        if let Ok(text) = value.cast_exact::<PyString>() {
            output.extend_from_slice(&python_string_bytes(text)?);
        } else if value.is_none() {
            output.extend_from_slice(b"None");
        } else if let Ok(flag) = value.cast_exact::<PyBool>() {
            output.extend_from_slice(if flag.is_true() { b"True" } else { b"False" });
        } else {
            return None;
        }
        remaining = rest;
    }
    if remaining.contains('}') {
        return None;
    }
    output.extend_from_slice(remaining.as_bytes());
    python_string_from_bytes(values.py(), &output)
}
