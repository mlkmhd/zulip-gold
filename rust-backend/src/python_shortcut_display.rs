//! Format notices about already-deleted Shortcut stories and epics.

use pyo3::prelude::*;
use pyo3::types::PyString;

use crate::python_text_bytes::{python_string_bytes, python_string_from_bytes};

#[pyfunction]
pub(crate) fn render_prepared_shortcut_deletion_notice<'py>(
    entity_type: &Bound<'py, PyString>,
    name: &Bound<'_, PyString>,
) -> Option<Bound<'py, PyString>> {
    let mut output = b"The ".to_vec();
    output.extend_from_slice(&python_string_bytes(entity_type)?);
    output.extend_from_slice(b" **");
    output.extend_from_slice(&python_string_bytes(name)?);
    output.extend_from_slice(b"** was deleted.");
    python_string_from_bytes(entity_type.py(), &output)
}
