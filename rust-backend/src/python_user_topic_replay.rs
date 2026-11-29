//! Apply an already selected user-topic event to the registration snapshot.

use pyo3::prelude::*;
use pyo3::types::{PyDict, PyInt, PyList, PyString};

use crate::python_schedule_replay::fields;

#[pyfunction]
pub(crate) fn apply_user_topic_event<'py>(
    py: Python<'py>,
    selected: &Bound<'py, PyAny>,
    event: &Bound<'py, PyAny>,
    inherit: i64,
    normalize: &Bound<'py, PyAny>,
) -> PyResult<bool> {
    let (Ok(rows), Some(event)) = (selected.cast_exact::<PyList>(), fields(event)) else {
        return Ok(false);
    };
    let (Some(kind), Some(policy)) = (
        event.get_item("type")?,
        event.get_item("visibility_policy")?,
    ) else {
        return Ok(false);
    };
    if !kind.is_exact_instance_of::<PyString>()
        || !kind.eq("user_topic")?
        || !policy.is_exact_instance_of::<PyInt>()
    {
        return Ok(false);
    }

    if !policy.eq(inherit)? {
        let row = PyDict::new(py);
        for key in [
            "stream_id",
            "topic_name",
            "visibility_policy",
            "last_updated",
        ] {
            let Some(value) = event.get_item(key)? else {
                return Ok(false);
            };
            row.set_item(key, value)?;
        }
        rows.append(row)?;
        return Ok(true);
    }

    // An empty snapshot never reads the event's topic or stream in Django.
    if rows.is_empty() {
        return Ok(true);
    }
    let (Some(topic), Some(stream)) = (event.get_item("topic_name")?, event.get_item("stream_id")?)
    else {
        return Ok(false);
    };
    if !topic.is_exact_instance_of::<PyString>() || !stream.is_exact_instance_of::<PyInt>() {
        return Ok(false);
    }

    let mut match_index = None;
    for (index, row) in rows.iter().enumerate() {
        let Some(row) = fields(&row) else {
            return Ok(false);
        };
        let Some(row_stream) = row.get_item("stream_id")? else {
            return Ok(false);
        };
        if !row_stream.is_exact_instance_of::<PyInt>() {
            return Ok(false);
        }
        if !row_stream.eq(&stream)? {
            continue;
        }
        let Some(row_topic) = row.get_item("topic_name")? else {
            return Ok(false);
        };
        if !row_topic.is_exact_instance_of::<PyString>() {
            return Ok(false);
        }
        let normalized = normalize.call1((&topic,))?;
        if !normalized.is_exact_instance_of::<PyString>() {
            return Ok(false);
        }
        if row_topic.eq(normalized)? {
            match_index = Some(index);
            break;
        }
    }
    if let Some(index) = match_index {
        // Mutate the original list, and remove only the first match.
        rows.del_item(index)?;
    }
    Ok(true)
}
