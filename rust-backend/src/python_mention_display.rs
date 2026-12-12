//! Render Mention notices while preserving Python string code points.

use pyo3::prelude::*;
use pyo3::types::PyString;

use crate::python_text_bytes::{python_string_bytes, python_string_from_bytes};

#[pyfunction]
pub(crate) fn render_prepared_mention_notice<'py>(
    title: &Bound<'py, PyString>,
    url: &Bound<'_, PyString>,
    description: &Bound<'_, PyString>,
) -> Option<Bound<'py, PyString>> {
    let mut output = b"**[".to_vec();
    output.extend_from_slice(&python_string_bytes(title)?);
    output.extend_from_slice(b"](");
    output.extend_from_slice(&python_string_bytes(url)?);
    output.extend_from_slice(b")**:\n\n``` quote\n");
    output.extend_from_slice(&python_string_bytes(description)?);
    output.extend_from_slice(b"\n```");
    python_string_from_bytes(title.py(), &output)
}
