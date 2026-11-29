//! Partition already selected subscription rows for Django replay.

use std::collections::HashSet;

use pyo3::prelude::*;
use pyo3::types::{PyInt, PyList, PySet};

use crate::python_schedule_replay::fields;

type Partition<'py> = (Bound<'py, PyList>, Bound<'py, PyList>);

fn exact_id(value: &Bound<'_, PyAny>) -> Option<i64> {
    value.cast_exact::<PyInt>().ok()?.extract().ok()
}

#[pyfunction]
pub(crate) fn partition_prepared_removed_subscriptions<'py>(
    py: Python<'py>,
    selected: &Bound<'py, PyAny>,
    removed_ids: &Bound<'py, PyAny>,
    include_subscribers: bool,
) -> PyResult<Option<Partition<'py>>> {
    let (Ok(selected), Ok(removed_ids)) = (
        selected.cast_exact::<PyList>(),
        removed_ids.cast_exact::<PySet>(),
    ) else {
        return Ok(None);
    };
    let Some(ids) = removed_ids
        .iter()
        .map(|value| exact_id(&value))
        .collect::<Option<HashSet<_>>>()
    else {
        return Ok(None);
    };
    let mut removed = Vec::new();
    let mut remaining = Vec::new();
    for row in selected.iter() {
        let Some(data) = fields(&row) else {
            return Ok(None);
        };
        let Some(id) = data.get_item("stream_id")?.as_ref().and_then(exact_id) else {
            return Ok(None);
        };
        if ids.contains(&id) {
            if include_subscribers {
                let subscribers = if data.contains("subscribers")? {
                    data.get_item("subscribers")?
                } else {
                    data.get_item("partial_subscribers")?
                };
                let Some(subscribers) = subscribers else {
                    return Ok(None);
                };
                let Ok(subscribers) = subscribers.cast_exact::<PyList>() else {
                    return Ok(None);
                };
                // Django may mutate this list after partitioning. A custom
                // member could run code during comparisons, so leave it to Django.
                if !subscribers
                    .iter()
                    .all(|member| member.is_exact_instance_of::<PyInt>())
                {
                    return Ok(None);
                }
            }
            removed.push(row);
        } else {
            remaining.push(row);
        }
    }
    Ok(Some((
        PyList::new(py, removed)?,
        PyList::new(py, remaining)?,
    )))
}
