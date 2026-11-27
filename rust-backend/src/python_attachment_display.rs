//! Serialize an already loaded attachment without changing selection or timestamp semantics.

use pyo3::prelude::*;
use pyo3::types::PyDict;

#[pyfunction]
pub(crate) fn project_prepared_attachment_fields<'py>(
    py: Python<'py>,
    attachment_id: &Bound<'py, PyAny>,
    name: &Bound<'py, PyAny>,
    path_id: &Bound<'py, PyAny>,
    size: &Bound<'py, PyAny>,
    create_time: &Bound<'py, PyAny>,
    message_ids: &Bound<'py, PyAny>,
) -> PyResult<Bound<'py, PyDict>> {
    let result = PyDict::new(py);
    for (key, value) in [
        ("id", attachment_id),
        ("name", name),
        ("path_id", path_id),
        ("size", size),
        ("create_time", create_time),
        ("message_ids", message_ids),
    ] {
        result.set_item(key, value)?;
    }
    Ok(result)
}
