//! Format the WordPress publication notice over prepared text.
use pyo3::prelude::*;
use pyo3::types::PyString;

use crate::python_text_bytes::{python_string_bytes, python_string_from_bytes};

#[pyfunction]
pub(crate) fn render_prepared_wordpress_notice<'py>(
    post_type: &Bound<'py, PyAny>,
    title: &Bound<'py, PyAny>,
    url: &Bound<'py, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let kind = python_string_bytes(post_type.cast_exact::<PyString>().ok()?)?;
    let title = python_string_bytes(title.cast_exact::<PyString>().ok()?)?;
    let url = python_string_bytes(url.cast_exact::<PyString>().ok()?)?;
    let mut body = Vec::new();
    body.extend_from_slice(b"New ");
    body.extend_from_slice(&kind);
    body.extend_from_slice(b" published:\n* [");
    body.extend_from_slice(&title);
    body.extend_from_slice(b"](");
    body.extend_from_slice(&url);
    body.extend_from_slice(b")");
    python_string_from_bytes(post_type.py(), &body)
}
