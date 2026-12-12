//! Render fixed lock and unlock messages for existing Netlify deployment events.

use pyo3::prelude::*;
use pyo3::types::PyString;

use crate::python_text_bytes::{python_string_bytes, python_string_from_bytes};

#[pyfunction]
pub(crate) fn render_prepared_netlify_lock_notice<'py>(
    build_name: &Bound<'py, PyString>,
    build_url: &Bound<'_, PyString>,
    branch_name: &Bound<'_, PyString>,
    locked: bool,
) -> Option<Bound<'py, PyString>> {
    let mut output = b"The build [".to_vec();
    output.extend_from_slice(&python_string_bytes(build_name)?);
    output.extend_from_slice(b"](");
    output.extend_from_slice(&python_string_bytes(build_url)?);
    output.extend_from_slice(b") on branch ");
    output.extend_from_slice(&python_string_bytes(branch_name)?);
    output.extend_from_slice(if locked {
        b" is now locked."
    } else {
        b" is now unlocked."
    });
    python_string_from_bytes(build_name.py(), &output)
}
