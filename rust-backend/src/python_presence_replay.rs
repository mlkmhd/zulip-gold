//! Replay a Django-selected presence event using its existing Python reader.

use pyo3::prelude::*;
use pyo3::types::{PyDict, PyInt, PyString};

use crate::python_schedule_replay::fields;

#[pyfunction]
pub(crate) fn apply_prepared_presence_event<'py>(
    state: &Bound<'py, PyAny>,
    event: &Bound<'py, PyAny>,
    slim: bool,
    simplified: bool,
    lookup: &Bound<'py, PyAny>,
) -> PyResult<bool> {
    let (Ok(state), Some(event)) = (state.cast_exact::<PyDict>(), fields(event)) else {
        return Ok(false);
    };
    let Some(kind) = event.get_item("type")? else {
        return Ok(false);
    };
    if !kind.is_exact_instance_of::<PyString>() || !kind.eq("presence")? {
        return Ok(false);
    }

    let (user_id, key) = if simplified {
        let Some(incoming) = event.get_item("presences")? else {
            return Ok(false);
        };
        let Some(incoming) = fields(&incoming) else {
            return Ok(false);
        };
        let Some((first, _)) = incoming.iter().next() else {
            // The legacy Python path raises StopIteration for an empty event.
            return Ok(false);
        };
        (first.clone(), first)
    } else {
        let Some(user_id) = event.get_item("user_id")? else {
            return Ok(false);
        };
        if !user_id.is_exact_instance_of::<PyInt>() {
            return Ok(false);
        }
        let key = if slim {
            user_id.str()?.into_any()
        } else {
            let Some(email) = event.get_item("email")? else {
                return Ok(false);
            };
            if !email.is_exact_instance_of::<PyString>() {
                return Ok(false);
            }
            email
        };
        (user_id, key)
    };

    // Evaluate the same Python read before accessing the destination, as in
    // Django's assignment. Once it runs, propagate errors without rerunning it.
    let row = lookup
        .call1((user_id, slim || simplified))?
        .get_item(&key)?;
    state.as_any().get_item("presences")?.set_item(key, row)?;
    Ok(true)
}
