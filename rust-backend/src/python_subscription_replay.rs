//! Partition already selected subscription rows for Django replay.

use std::collections::{BTreeSet, HashSet};

use pyo3::prelude::*;
use pyo3::types::{PyBool, PyInt, PyList, PySet, PyString};

use crate::python_schedule_replay::{fields, int_field};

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

type Addition<'py> = (Bound<'py, PyList>, Bound<'py, PySet>);

#[pyfunction]
pub(crate) fn partition_prepared_added_subscriptions<'py>(
    py: Python<'py>,
    state: &Bound<'py, PyAny>,
    event: &Bound<'py, PyAny>,
) -> PyResult<Option<Addition<'py>>> {
    let (Some(state), Some(event)) = (fields(state), fields(event)) else {
        return Ok(None);
    };
    let (Some(current), Some(added)) = (
        state.get_item("subscriptions")?,
        event.get_item("subscriptions")?,
    ) else {
        return Ok(None);
    };
    let (Ok(current), Ok(added)) = (current.cast_exact::<PyList>(), added.cast_exact::<PyList>())
    else {
        return Ok(None);
    };
    let Some(existing_ids) = current
        .iter()
        .map(|row| int_field(&row, "stream_id"))
        .collect::<Option<HashSet<_>>>()
    else {
        return Ok(None);
    };
    let added_ids = PySet::empty(py)?;
    let mut new_rows = Vec::new();
    for row in added.iter() {
        let Some(id) = int_field(&row, "stream_id") else {
            return Ok(None);
        };
        added_ids.add(id)?;
        // Compare with the pre-event snapshot, not rows added earlier in
        // this event. Django preserves duplicates in a single event.
        if !existing_ids.contains(&id) {
            new_rows.push(row);
        }
    }
    Ok(Some((PyList::new(py, new_rows)?, added_ids)))
}

#[pyfunction]
pub(crate) fn without_prepared_added_subscriptions<'py>(
    py: Python<'py>,
    rows: &Bound<'py, PyAny>,
    added_ids: &Bound<'py, PyAny>,
) -> PyResult<Option<Bound<'py, PyList>>> {
    let (Ok(rows), Ok(added_ids)) = (rows.cast_exact::<PyList>(), added_ids.cast_exact::<PySet>())
    else {
        return Ok(None);
    };
    if !added_ids
        .iter()
        .all(|id| id.is_exact_instance_of::<PyInt>())
    {
        return Ok(None);
    }
    let mut remaining = Vec::new();
    for row in rows.iter() {
        let Some(id) = int_field(&row, "stream_id") else {
            return Ok(None);
        };
        if !added_ids.contains(id)? {
            remaining.push(row);
        }
    }
    Ok(Some(PyList::new(py, remaining)?))
}

fn id_set(list: &Bound<'_, PyAny>) -> Option<HashSet<i64>> {
    list.cast_exact::<PyList>()
        .ok()?
        .iter()
        .map(|value| exact_id(&value))
        .collect()
}

#[pyfunction]
pub(crate) fn replay_prepared_subscription_peers<'py>(
    py: Python<'py>,
    state: &Bound<'py, PyAny>,
    event: &Bound<'py, PyAny>,
    add: bool,
) -> PyResult<bool> {
    let (Some(state), Some(event)) = (fields(state), fields(event)) else {
        return Ok(false);
    };
    let (Some(streams), Some(users)) = (
        event.get_item("stream_ids")?.as_ref().and_then(id_set),
        event.get_item("user_ids")?.as_ref().and_then(id_set),
    ) else {
        return Ok(false);
    };
    let mut pending = Vec::new();
    for state_key in ["subscriptions", "unsubscribed", "never_subscribed"] {
        let Some(rows) = state.get_item(state_key)? else {
            return Ok(false);
        };
        let Ok(rows) = rows.cast_exact::<PyList>() else {
            return Ok(false);
        };
        for row in rows.iter() {
            let Some(data) = fields(&row) else {
                return Ok(false);
            };
            let Some(id) = data.get_item("stream_id")?.as_ref().and_then(exact_id) else {
                return Ok(false);
            };
            if !streams.contains(&id) {
                continue;
            }
            let key = if data.contains("subscribers")? {
                "subscribers"
            } else {
                "partial_subscribers"
            };
            let Some(current) = data.get_item(key)? else {
                return Ok(false);
            };
            let Ok(current) = current.cast_exact::<PyList>() else {
                return Ok(false);
            };
            let Some(ids): Option<Vec<_>> =
                current.iter().map(|member| exact_id(&member)).collect()
            else {
                return Ok(false);
            };
            let updated = if add {
                // Add normalizes to sorted unique IDs. Remove only filters.
                let mut merged = ids.into_iter().collect::<BTreeSet<_>>();
                merged.extend(users.iter().copied());
                PyList::new(py, merged)?
            } else {
                let remaining: Vec<_> = current
                    .iter()
                    .zip(ids)
                    .filter_map(|(member, id)| (!users.contains(&id)).then_some(member))
                    .collect();
                PyList::new(py, remaining)?
            };
            pending.push((data.clone(), key, updated));
        }
    }
    for (row, key, updated) in pending {
        row.set_item(key, updated)?;
    }
    Ok(true)
}

#[pyfunction]
pub(crate) fn replay_prepared_subscription_update(
    state: &Bound<'_, PyAny>,
    event: &Bound<'_, PyAny>,
) -> PyResult<bool> {
    let (Some(state), Some(data)) = (fields(state), fields(event)) else {
        return Ok(false);
    };
    let (Some(target), Some(property), Some(value), Some(rows)) = (
        int_field(event, "stream_id"),
        data.get_item("property")?,
        data.get_item("value")?,
        state.get_item("subscriptions")?,
    ) else {
        return Ok(false);
    };
    let (Ok(property), Ok(rows)) = (
        property.cast_exact::<PyString>(),
        rows.cast_exact::<PyList>(),
    ) else {
        return Ok(false);
    };
    let mut matching = Vec::new();
    for row in rows.iter() {
        let Some(sub) = fields(&row) else {
            return Ok(false);
        };
        let Some(id) = sub.get_item("stream_id")?.as_ref().and_then(exact_id) else {
            return Ok(false);
        };
        if id == target {
            matching.push(sub.clone());
        }
    }
    for sub in matching {
        sub.set_item(property, &value)?;
    }
    Ok(true)
}

type SettingField<'py> = (Bound<'py, PyString>, Bound<'py, PyAny>);
type SettingWrite<'py> = (
    Bound<'py, PyString>,
    Bound<'py, PyAny>,
    Vec<SettingField<'py>>,
);

#[pyfunction]
pub(crate) fn prepare_subscription_setting_write<'py>(
    py: Python<'py>,
    property: &Bound<'py, PyAny>,
    value: &Bound<'py, PyAny>,
) -> Option<SettingWrite<'py>> {
    let field = property.cast_exact::<PyString>().ok()?;
    let field_name = field.to_str().ok()?;
    match field_name {
        "in_home_view" | "is_muted" => {
            let input = value.cast_exact::<PyBool>().ok()?.is_true();
            let legacy_key = pyo3::intern!(py, "in_home_view");
            let database_key = pyo3::intern!(py, "is_muted");
            let muted = if field_name == "in_home_view" {
                !input
            } else {
                input
            };
            let database_value = PyBool::new(py, muted).to_owned().into_any();
            let legacy_value = PyBool::new(py, !muted).to_owned().into_any();
            Some((
                database_key.clone(),
                database_value.clone(),
                vec![
                    (legacy_key.clone(), legacy_value),
                    (database_key.clone(), database_value),
                ],
            ))
        }
        "color" if value.is_exact_instance_of::<PyString>() => Some((
            field.clone(),
            value.clone(),
            vec![(field.clone(), value.clone())],
        )),
        "desktop_notifications"
        | "audible_notifications"
        | "push_notifications"
        | "email_notifications"
        | "pin_to_top"
        | "wildcard_mentions_notify"
            if value.is_exact_instance_of::<PyBool>() =>
        {
            Some((
                field.clone(),
                value.clone(),
                vec![(field.clone(), value.clone())],
            ))
        }
        _ => None,
    }
}
