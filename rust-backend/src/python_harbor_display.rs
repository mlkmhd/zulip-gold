//! Format a validated Harbor image-push notification.

use pyo3::prelude::*;
use pyo3::types::PyString;

use crate::python_text_bytes::{python_string_bytes, python_string_from_bytes};

#[pyfunction]
pub(crate) fn render_prepared_harbor_push<'py>(
    image: &Bound<'py, PyString>,
    operator: Option<&Bound<'_, PyString>>,
) -> Option<Bound<'py, PyString>> {
    let operator = match operator {
        Some(value) => Some(python_string_bytes(value)?),
        None => None,
    };
    let mut output = Vec::new();
    if let Some(operator) = operator.filter(|value| !value.is_empty()) {
        output.extend_from_slice(&operator);
        output.extend_from_slice(b" pushed image `");
        output.extend_from_slice(&python_string_bytes(image)?);
        output.extend_from_slice(b"`.");
    } else {
        output.extend_from_slice(b"Image `");
        output.extend_from_slice(&python_string_bytes(image)?);
        output.extend_from_slice(b"` was pushed.");
    }
    python_string_from_bytes(image.py(), &output)
}
