//! Replay already selected organization emoji events in the Django snapshot.

use pyo3::prelude::*;
use pyo3::types::{PyDict, PyString};

use crate::python_schedule_replay::fields;

#[pyfunction]
pub(crate) fn replay_realm_emoji_event<'py>(
    selected: &Bound<'py, PyAny>,
    event: &Bound<'py, PyAny>,
    model_fields: &Bound<'py, PyAny>,
) -> PyResult<Option<Bound<'py, PyDict>>> {
    let Some(event) = fields(event) else {
        return Ok(None);
    };
    let (Some(kind), Some(op)) = (event.get_item("type")?, event.get_item("op")?) else {
        return Ok(None);
    };
    if !kind.is_exact_instance_of::<PyString>() || !kind.eq("realm_emoji")? {
        return Ok(None);
    }
    let Ok(op) = op.cast_exact::<PyString>() else {
        return Ok(None);
    };
    let op = op.to_str().ok();
    if op == Some("update") {
        let Some(incoming) = event.get_item("realm_emoji")? else {
            return Ok(None);
        };
        return Ok(incoming.cast_exact::<PyDict>().ok().cloned());
    }
    let Some(selected) = fields(selected) else {
        return Ok(None);
    };
    match op {
        Some("add") => {
            let Some(incoming) = event.get_item("emoji")? else {
                return Ok(None);
            };
            let Some(incoming) = fields(&incoming) else {
                return Ok(None);
            };
            let Some(id) = incoming.get_item("id")? else {
                return Ok(None);
            };
            if !id.is_exact_instance_of::<PyString>() {
                return Ok(None);
            }
            selected.set_item(id, incoming)?;
        }
        Some("update_one") => {
            let (Some(id), Some(data)) = (event.get_item("emoji_id")?, event.get_item("data")?)
            else {
                return Ok(None);
            };
            let (Some(data), Some(model_fields)) = (fields(&data), fields(model_fields)) else {
                return Ok(None);
            };
            if !id.is_exact_instance_of::<PyString>() {
                return Ok(None);
            }
            let mut updates = Vec::new();
            for (field, _) in model_fields.iter() {
                if let Some(value) = data.get_item(&field)? {
                    updates.push((field, value));
                }
            }
            if !updates.is_empty() {
                let Some(row) = selected.get_item(id)? else {
                    return Ok(None);
                };
                let Some(row) = fields(&row) else {
                    return Ok(None);
                };
                for (field, value) in updates {
                    row.set_item(field, value)?;
                }
            }
        }
        _ => return Ok(None),
    }
    Ok(Some(selected.clone()))
}
