//! Format already validated Canarytoken alert display text.

use pyo3::prelude::*;
use pyo3::types::PyString;

use crate::python_text_bytes::{python_string_bytes, python_string_from_bytes};

#[pyfunction]
pub(crate) fn render_prepared_canarytoken<'py>(
    formatted_time: &Bound<'py, PyString>,
    memo: &Bound<'_, PyString>,
    manage_url: &Bound<'_, PyString>,
) -> Option<Bound<'py, PyString>> {
    let mut output = b"**:alert: Canarytoken has been triggered on ".to_vec();
    output.extend_from_slice(&python_string_bytes(formatted_time)?);
    output.extend_from_slice(b"!**\n\n");
    output.extend_from_slice(&python_string_bytes(memo)?);
    output.extend_from_slice(b" \n\n[Manage this canarytoken](");
    output.extend_from_slice(&python_string_bytes(manage_url)?);
    output.push(b')');
    python_string_from_bytes(formatted_time.py(), &output)
}
