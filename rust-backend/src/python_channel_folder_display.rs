//! Stable display ordering of already selected channel folder rows.

use pyo3::prelude::*;
use pyo3::types::{PyBool, PyDict, PyInt, PyList, PyString, PyType};

#[pyfunction]
pub(crate) fn plan_channel_folder_display_order(keys: &Bound<'_, PyAny>) -> Option<Vec<usize>> {
    let keys = keys.cast_exact::<PyList>().ok()?;
    let mut indexed = keys
        .iter()
        .enumerate()
        .map(|(position, key)| {
            let key = key.cast_exact::<PyInt>().ok()?.extract::<i64>().ok()?;
            Some((key, position))
        })
        .collect::<Option<Vec<_>>>()?;
    // First compare the selected sort key, then the original index.
    indexed.sort_unstable();
    Some(indexed.into_iter().map(|(_, position)| position).collect())
}

#[pyfunction]
pub(crate) fn sort_prepared_channel_folder_rows<'py>(
    folders: &Bound<'py, PyAny>,
    folder_type: &Bound<'py, PyType>,
    key: &str,
) -> Option<Vec<Bound<'py, PyAny>>> {
    if !matches!(key, "order" | "id") {
        return None;
    }
    let folders = folders.cast_exact::<PyList>().ok()?;
    let mut ranked = Vec::with_capacity(folders.len());
    for (position, folder) in folders.iter().enumerate() {
        if !folder.get_type().is(folder_type) {
            return None;
        }
        let value = folder.getattr(key).ok()?;
        let rank = value.cast_exact::<PyInt>().ok()?.extract::<i64>().ok()?;
        ranked.push((rank, position, folder));
    }
    // Including the input position preserves Python's ordering for tied keys.
    ranked.sort_unstable_by_key(|(rank, position, _)| (*rank, *position));
    Some(ranked.into_iter().map(|(_, _, folder)| folder).collect())
}

#[pyfunction]
pub(crate) fn assemble_channel_folder_payloads<'py>(
    folders: &Bound<'py, PyAny>,
    folder_type: &Bound<'py, PyType>,
) -> PyResult<Option<Vec<Bound<'py, PyDict>>>> {
    let Ok(folders) = folders.cast_exact::<PyList>() else {
        return Ok(None);
    };
    let mut payloads = Vec::with_capacity(folders.len());
    for folder in folders.iter() {
        let Some(payload) = channel_folder_payload(&folder, folder_type)? else {
            return Ok(None);
        };
        payloads.push(payload);
    }
    Ok(Some(payloads))
}

fn channel_folder_payload<'py>(
    folder: &Bound<'py, PyAny>,
    folder_type: &Bound<'py, PyType>,
) -> PyResult<Option<Bound<'py, PyDict>>> {
    if !folder.get_type().is(folder_type) {
        return Ok(None);
    }
    let payload = PyDict::new(folder.py());
    for field in [
        "id",
        "name",
        "description",
        "rendered_description",
        "order",
        "creator_id",
        "date_created",
        "is_archived",
    ] {
        let value = folder.getattr(field)?;
        let ordinary = match field {
            "name" | "description" | "rendered_description" => {
                value.is_exact_instance_of::<PyString>()
            }
            "is_archived" => value.is_exact_instance_of::<PyBool>(),
            "creator_id" => value.is_none() || value.is_exact_instance_of::<PyInt>(),
            _ => value.is_exact_instance_of::<PyInt>(),
        };
        if !ordinary {
            return Ok(None);
        }
        payload.set_item(field, value)?;
    }
    Ok(Some(payload))
}

#[pyfunction]
pub(crate) fn assemble_ordered_channel_folder_payloads<'py>(
    folders: &Bound<'py, PyAny>,
    folder_type: &Bound<'py, PyType>,
) -> PyResult<Option<Vec<Bound<'py, PyDict>>>> {
    let Ok(folders) = folders.cast_exact::<PyList>() else {
        return Ok(None);
    };
    let mut ranked = Vec::with_capacity(folders.len());
    for (position, folder) in folders.iter().enumerate() {
        let Some(payload) = channel_folder_payload(&folder, folder_type)? else {
            return Ok(None);
        };
        let Some(rank) = payload
            .get_item("order")?
            .and_then(|value| value.extract::<i64>().ok())
        else {
            return Ok(None);
        };
        ranked.push((rank, position, payload));
    }
    ranked.sort_unstable_by_key(|(rank, position, _)| (*rank, *position));
    Ok(Some(
        ranked.into_iter().map(|(_, _, payload)| payload).collect(),
    ))
}

#[pyfunction]
pub(crate) fn render_prepared_channel_folder_update_fields<'py>(
    name: &Bound<'py, PyAny>,
    description: &Bound<'py, PyAny>,
    rendered_description: &Bound<'py, PyAny>,
    archived: &Bound<'py, PyAny>,
) -> PyResult<Option<Bound<'py, PyDict>>> {
    let text = [
        ("name", name),
        ("description", description),
        ("rendered_description", rendered_description),
    ];
    if text
        .iter()
        .any(|(_, item)| !item.is_none() && item.cast_exact::<PyString>().is_err())
        || (!archived.is_none() && archived.cast_exact::<PyBool>().is_err())
    {
        return Ok(None);
    }
    let output = PyDict::new(name.py());
    for (key, item) in text {
        if !item.is_none() {
            output.set_item(key, item)?;
        }
    }
    if !archived.is_none() {
        output.set_item("is_archived", archived)?;
    }
    Ok(Some(output))
}
