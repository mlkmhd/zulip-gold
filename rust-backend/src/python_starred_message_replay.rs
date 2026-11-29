//! Apply already selected starred-message flag deltas to the register list.

use std::collections::HashSet;

use pyo3::prelude::*;
use pyo3::types::{PyInt, PyList, PyString};

fn message_id(value: &Bound<'_, PyAny>) -> Option<i64> {
    value.cast_exact::<PyInt>().ok()?.extract().ok()
}

#[pyfunction]
pub(crate) fn replay_starred_message_event<'py>(
    py: Python<'py>,
    selected: &Bound<'py, PyAny>,
    operation: &Bound<'py, PyAny>,
    messages: &Bound<'py, PyAny>,
) -> PyResult<Option<Bound<'py, PyList>>> {
    let (Ok(selected), Ok(operation), Ok(messages)) = (
        selected.cast_exact::<PyList>(),
        operation.cast_exact::<PyString>(),
        messages.cast_exact::<PyList>(),
    ) else {
        return Ok(None);
    };

    match operation.to_str().ok() {
        Some("add") => {
            // The original list is retained, including every duplicate.
            selected.set_slice(selected.len(), selected.len(), messages.as_any())?;
            Ok(Some(selected.clone()))
        }
        Some("remove") => {
            if messages.is_empty() {
                return Ok(Some(PyList::new(py, selected.iter())?));
            }
            let Some(removed) = messages
                .iter()
                .map(|value| message_id(&value))
                .collect::<Option<HashSet<_>>>()
            else {
                return Ok(None);
            };
            let mut retained = Vec::with_capacity(selected.len());
            for value in selected.iter() {
                let Some(id) = message_id(&value) else {
                    return Ok(None);
                };
                if !removed.contains(&id) {
                    retained.push(value);
                }
            }
            Ok(Some(PyList::new(py, retained)?))
        }
        _ => Ok(None),
    }
}
