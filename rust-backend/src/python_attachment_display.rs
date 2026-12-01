//! Serialize an already loaded attachment without changing selection or timestamp semantics.

use pyo3::prelude::*;
use pyo3::types::{PyDict, PyList};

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

#[pyfunction]
pub(crate) fn serialize_prepared_attachment_models<'py>(
    models: &Bound<'py, PyList>,
    model_type: &Bound<'py, PyAny>,
    mktime: &Bound<'py, PyAny>,
    as_int: &Bound<'py, PyAny>,
) -> PyResult<Bound<'py, PyList>> {
    serialize_attachment_rows(models.as_any(), model_type, mktime, as_int)
}

#[pyfunction]
pub(crate) fn serialize_projected_attachment_models<'py>(
    models: &Bound<'py, PyAny>,
    queryset_type: &Bound<'py, PyAny>,
    model_type: &Bound<'py, PyAny>,
    mktime: &Bound<'py, PyAny>,
    as_int: &Bound<'py, PyAny>,
) -> PyResult<Option<Bound<'py, PyList>>> {
    if !models.get_type().is(queryset_type) {
        return Ok(None);
    }
    serialize_attachment_rows(models, model_type, mktime, as_int).map(Some)
}

fn serialize_attachment_rows<'py>(
    models: &Bound<'py, PyAny>,
    model_type: &Bound<'py, PyAny>,
    mktime: &Bound<'py, PyAny>,
    as_int: &Bound<'py, PyAny>,
) -> PyResult<Bound<'py, PyList>> {
    let py = models.py();
    let output = PyList::empty(py);
    // Preflight model types before invoking any date or display callbacks.
    for item in models.try_iter()? {
        if !item?.get_type().is(model_type) {
            for item in models.try_iter()? {
                output.append(item?.call_method0("to_dict")?)?;
            }
            return Ok(output);
        }
    }
    for item in models.try_iter()? {
        let item = item?;
        let id = item.getattr("id")?;
        let name = item.getattr("file_name")?;
        let path_id = item.getattr("path_id")?;
        let size = item.getattr("size")?;
        let time_tuple = item.getattr("create_time")?.call_method0("timetuple")?;
        let create_time = as_int.call1((mktime.call1((time_tuple,))?,))?;
        let message_ids = PyList::empty(py);
        for message in item.getattr("messages")?.call_method0("all")?.try_iter()? {
            message_ids.append(message?.getattr("id")?)?;
        }
        output.append(project_prepared_attachment_fields(
            py,
            &id,
            &name,
            &path_id,
            &size,
            &create_time,
            message_ids.as_any(),
        )?)?;
    }
    Ok(output)
}
