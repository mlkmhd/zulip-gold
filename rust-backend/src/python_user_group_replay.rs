//! Replay metadata for user groups already selected by Django.

use pyo3::prelude::*;
use pyo3::types::{PyInt, PyList, PyString};

use crate::python_schedule_replay::{fields, int_field};

#[pyfunction]
pub(crate) fn apply_prepared_user_group_event<'py>(
    py: Python<'py>,
    selected: &Bound<'py, PyAny>,
    event: &Bound<'py, PyAny>,
) -> PyResult<bool> {
    let (Ok(groups), Some(event)) = (selected.cast_exact::<PyList>(), fields(event)) else {
        return Ok(false);
    };
    let (Some(kind), Some(op)) = (event.get_item("type")?, event.get_item("op")?) else {
        return Ok(false);
    };
    if !kind.is_exact_instance_of::<PyString>() || !kind.eq("user_group")? {
        return Ok(false);
    }
    let Ok(op) = op.cast_exact::<PyString>() else {
        return Ok(false);
    };
    match op.to_str().ok() {
        Some("add") => {
            let Some(incoming) = event.get_item("group")? else {
                return Ok(false);
            };
            let Some(mut ordered) = groups
                .iter()
                .chain([incoming])
                .map(|row| Some((int_field(&row, "id")?, row)))
                .collect::<Option<Vec<_>>>()
            else {
                return Ok(false);
            };
            // Python sort is stable and the incoming group is appended first.
            ordered.sort_by_key(|(id, _)| *id);
            let output = PyList::new(py, ordered.into_iter().map(|(_, row)| row))?;
            groups.set_slice(0, groups.len(), output.as_any())?;
        }
        Some("update") => {
            if groups.is_empty() {
                return Ok(true);
            }
            let (Some(id), Some(data)) = (event.get_item("group_id")?, event.get_item("data")?)
            else {
                return Ok(false);
            };
            let Some(id) = id
                .cast_exact::<PyInt>()
                .ok()
                .and_then(|id| id.extract::<i64>().ok())
            else {
                return Ok(false);
            };
            let Some(data) = fields(&data) else {
                return Ok(false);
            };
            if data.contains("id")? {
                return Ok(false);
            }
            let mut affected = Vec::new();
            for row in groups.iter() {
                let Some(row_id) = int_field(&row, "id") else {
                    return Ok(false);
                };
                if row_id == id {
                    affected.push(row);
                }
            }
            for row in affected {
                for (key, value) in data.iter() {
                    row.set_item(key, value)?;
                }
            }
        }
        _ => return Ok(false),
    }
    Ok(true)
}
