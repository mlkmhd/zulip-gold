use std::collections::HashMap;

use pyo3::prelude::*;
use pyo3::types::{PyInt, PyList, PyString, PyTuple};

#[pyfunction]
pub(crate) fn group_prepared_missed_email_rows(keys: &Bound<'_, PyAny>) -> Option<Vec<Vec<usize>>> {
    let keys = keys.cast_exact::<PyList>().ok()?;
    let mut recipient_indexes = HashMap::<i64, usize>::new();
    let mut message_indexes = HashMap::<(i64, i64), usize>::new();
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for (index, key) in keys.iter().enumerate() {
        let key = key.cast_exact::<PyTuple>().ok()?;
        if key.len() != 2 {
            return None;
        }
        let recipient = key
            .get_item(0)
            .ok()?
            .cast_exact::<PyInt>()
            .ok()?
            .extract()
            .ok()?;
        let message = key
            .get_item(1)
            .ok()?
            .cast_exact::<PyInt>()
            .ok()?
            .extract()
            .ok()?;
        let next_group = groups.len();
        let group_index = *recipient_indexes.entry(recipient).or_insert(next_group);
        if group_index == next_group {
            groups.push(Vec::new());
        }
        let group = &mut groups[group_index];
        let next_message = group.len();
        let position = *message_indexes
            .entry((recipient, message))
            .or_insert(next_message);
        if position == next_message {
            group.push(index);
        } else {
            // Python dict assignment replaces the value without moving the key.
            group[position] = index;
        }
    }
    Some(groups)
}

#[pyfunction]
pub(crate) fn format_prepared_missed_group_email_title(names: &Bound<'_, PyAny>) -> Option<String> {
    let names = names.cast_exact::<PyList>().ok()?;
    let count = names.len();
    if count < 2 {
        return None;
    }
    let as_text = |index| {
        let name = names.get_item(index).ok()?;
        Some(
            name.cast_exact::<PyString>()
                .ok()?
                .to_str()
                .ok()?
                .to_owned(),
        )
    };
    let first = as_text(0)?;
    let second = as_text(1)?;
    Some(match count {
        2 => format!("{first} and {second}"),
        3 => format!("{first}, {second}, and {}", as_text(2)?),
        _ => format!("{first}, {second}, and {} others", count - 2),
    })
}

/// Group Django-selected messages in encounter order without looking up any
/// other messages. Python's topic normalization and dict semantics stay intact.
#[pyfunction]
pub(crate) fn bucket_prepared_missed_email_messages<'py>(
    messages: &Bound<'py, PyAny>,
) -> PyResult<Bound<'py, pyo3::types::PyDict>> {
    let py = messages.py();
    let groups = pyo3::types::PyDict::new(py);
    for message in messages.try_iter()? {
        let message = message?;
        let recipient = message.getattr("recipient_id")?;
        let topic = message.call_method0("topic_name")?.call_method0("lower")?;
        let key = PyTuple::new(py, [recipient, topic])?;
        if let Some(bucket) = groups.get_item(&key)? {
            bucket.cast::<PyList>()?.append(message)?;
        } else {
            groups.set_item(key, PyList::new(py, [message])?)?;
        }
    }
    Ok(groups)
}

/// Rank existing buckets after Django has added its authorized context.
#[pyfunction]
pub(crate) fn order_prepared_missed_email_buckets<'py>(
    buckets: &Bound<'py, PyAny>,
) -> Option<Vec<Bound<'py, PyAny>>> {
    let buckets = buckets.cast_exact::<pyo3::types::PyDict>().ok()?;
    let mut ranked = Vec::with_capacity(buckets.len());
    for (key, messages) in buckets.iter() {
        let messages = messages.cast_exact::<PyList>().ok()?;
        let mut latest = None;
        for message in messages.iter() {
            let id: i64 = message
                .getattr("id")
                .ok()?
                .cast_exact::<PyInt>()
                .ok()?
                .extract()
                .ok()?;
            latest = Some(latest.map_or(id, |previous: i64| previous.max(id)));
        }
        ranked.push((latest?, key));
    }
    // Stable ordering retains encounter order when two buckets share a maximum.
    ranked.sort_by_key(|(latest, _)| *latest);
    Some(ranked.into_iter().map(|(_, key)| key).collect())
}

/// Prepare an individual bucket after recipient, topic and context selection.
#[pyfunction]
pub(crate) fn deduplicate_prepared_missed_email_bucket<'py>(
    messages: &Bound<'py, PyAny>,
    message_ids: &Bound<'py, PyAny>,
) -> PyResult<Bound<'py, PyList>> {
    let py = messages.py();
    let none = py.None().into_bound(py);
    let unique = pyo3::types::PyDict::new(py);

    for message in messages.try_iter()? {
        let message = message?;
        let info = message_ids.call_method1("get", (message.getattr("id")?,))?;
        let row = pyo3::types::PyDict::new(py);
        row.set_item("message", &message)?;
        let trigger = if info.is_truthy()? {
            info.getattr("trigger")?
        } else {
            none.clone()
        };
        row.set_item("trigger", trigger)?;
        let group = if info.is_none() {
            none.clone()
        } else {
            info.getattr("mentioned_user_group_id")?
        };
        row.set_item("mentioned_user_group_id", group)?;

        // Assignment replaces the row without moving the message's first position.
        unique.set_item(message.getattr("id")?, row)?;
    }
    Ok(unique.values())
}

/// Summarize existing row metadata for missed-email template flags.
#[pyfunction]
pub(crate) fn summarize_prepared_missed_email_flags<'py>(
    rows: &Bound<'py, PyList>,
    unique_triggers: &Bound<'py, pyo3::types::PySet>,
    personal_trigger: &str,
    flag_triggers: Vec<(String, String, bool)>,
) -> PyResult<Bound<'py, pyo3::types::PyDict>> {
    let flags = pyo3::types::PyDict::new(rows.py());
    let direct_mention = unique_triggers.contains(personal_trigger)?;
    let mut mention = direct_mention;
    let mut personal_mentioned = false;
    if direct_mention {
        for row in rows.iter() {
            if row.get_item("trigger")?.eq(personal_trigger)?
                && row.get_item("mentioned_user_group_id")?.is_none()
            {
                personal_mentioned = true;
                break;
            }
        }
    }
    for (flag, trigger, counts_as_mention) in flag_triggers {
        let present = unique_triggers.contains(trigger)?;
        mention |= counts_as_mention && present;
        flags.set_item(flag, present)?;
    }
    flags.set_item("mention", mention)?;
    flags.set_item("personal_mentioned", personal_mentioned)?;
    Ok(flags)
}

/// Collect sender objects solely from rows the email worker has already selected.
#[pyfunction]
pub(crate) fn collect_prepared_missed_email_senders<'py>(
    rows: &Bound<'py, PyList>,
    mention_triggers: Option<&Bound<'py, PyTuple>>,
) -> PyResult<Bound<'py, PyList>> {
    let py = rows.py();
    let senders = pyo3::types::PySet::empty(py)?;
    for row in rows.iter() {
        if let Some(triggers) = mention_triggers {
            if !triggers.contains(row.get_item("trigger")?)? {
                continue;
            }
        }
        // Keep Python model equality, identity and the existing set iteration order.
        senders.add(row.get_item("message")?.getattr("sender")?)?;
    }
    PyList::new(py, senders.iter().collect::<Vec<_>>())
}
