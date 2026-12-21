use std::collections::BTreeMap;

use pyo3::prelude::*;
use pyo3::{
    exceptions::PyKeyError,
    types::{PyBool, PyDict, PyInt, PyList, PySet, PyString},
};

use crate::event_storage::{acknowledgment, flag_event_key};

#[pyclass]
#[derive(Default)]
pub(crate) struct EventPollConnection {
    #[pyo3(get)]
    handler_id: Option<i64>,
    #[pyo3(get)]
    client_name: Option<String>,
}

#[pymethods]
impl EventPollConnection {
    #[new]
    fn new() -> Self {
        Self::default()
    }

    fn attach(&mut self, handler_id: i64, client_name: String) {
        self.handler_id = Some(handler_id);
        self.client_name = Some(client_name);
    }

    fn detach(&mut self, expected_handler: Option<i64>) -> Option<(i64, Option<String>)> {
        let handler = self.handler_id?;
        if expected_handler.is_some_and(|expected| expected != handler) {
            return None;
        }
        self.handler_id = None;
        Some((handler, self.client_name.take()))
    }
}

#[pyfunction]
pub(crate) fn lookup_event_queue<'py>(
    clients: &Bound<'py, PyDict>,
    user_id: &Bound<'py, PyAny>,
    queue_id: &Bound<'py, PyString>,
) -> PyResult<(Option<Bound<'py, PyAny>>, bool)> {
    let Some(client) = clients.get_item(queue_id)? else {
        return Ok((None, false));
    };
    let authorized = user_id.eq(client.getattr(pyo3::intern!(clients.py(), "user_profile_id"))?)?;
    Ok((Some(client), authorized))
}

#[pyfunction]
pub(crate) fn prepare_event_poll(
    client: &Bound<'_, PyAny>,
    cursor: &Bound<'_, PyAny>,
    dont_block: bool,
) -> PyResult<(&'static str, bool)> {
    let py = client.py();
    let queue = client.getattr(pyo3::intern!(py, "event_queue"))?;
    let acknowledgment = queue.call_method1(pyo3::intern!(py, "acknowledge"), (cursor,))?;
    if acknowledgment.eq("stale")? {
        return Ok(("stale", false));
    }
    if acknowledgment.eq("missing")? {
        return Ok(("missing", false));
    }
    let replaced = client
        .call_method0(pyo3::intern!(py, "finish_current_handler"))?
        .is_truthy()?;
    let empty = queue
        .call_method0(pyo3::intern!(py, "empty"))?
        .is_truthy()?;
    Ok((
        if !empty || dont_block {
            "ready"
        } else {
            "wait"
        },
        replaced,
    ))
}

type Sweep<'py> = (
    Bound<'py, PySet>,
    Bound<'py, PySet>,
    Bound<'py, PySet>,
    Bound<'py, PySet>,
    Bound<'py, PySet>,
);

#[pyfunction]
pub(crate) fn plan_event_queue_gc<'py>(
    clients: &Bound<'py, PyDict>,
    now: f64,
    offline_timeout: f64,
) -> PyResult<Sweep<'py>> {
    let py = clients.py();
    let expired = PySet::empty(py)?;
    let users = PySet::empty(py)?;
    let realms = PySet::empty(py)?;
    let offline = PySet::empty(py)?;
    let offline_users = PySet::empty(py)?;
    let handler = pyo3::intern!(py, "current_handler_id");
    let last_connection = pyo3::intern!(py, "last_connection_time");
    let queue_timeout = pyo3::intern!(py, "queue_timeout");
    let is_offline = pyo3::intern!(py, "offline");
    let user_id = pyo3::intern!(py, "user_profile_id");
    let realm_id = pyo3::intern!(py, "realm_id");
    for (queue_id, client) in clients.iter() {
        if !client.getattr(handler)?.is_none() {
            continue;
        }
        let idle = now - client.getattr(last_connection)?.extract::<f64>()?;
        if idle >= client.getattr(queue_timeout)?.extract::<f64>()? {
            expired.add(queue_id)?;
            users.add(client.getattr(user_id)?)?;
            realms.add(client.getattr(realm_id)?)?;
        } else if idle >= offline_timeout && !client.getattr(is_offline)?.is_truthy()? {
            offline.add(queue_id)?;
            offline_users.add(client.getattr(user_id)?)?;
        }
    }
    Ok((expired, users, realms, offline, offline_users))
}

fn prune_queue_index(
    index: &Bound<'_, PyDict>,
    affected: &Bound<'_, PyAny>,
    expired: &Bound<'_, PyAny>,
) -> PyResult<()> {
    let py = index.py();
    let event_queue = pyo3::intern!(py, "event_queue");
    let id = pyo3::intern!(py, "id");
    for key in affected.try_iter()? {
        let key = key?;
        let Some(existing) = index.get_item(&key)? else {
            continue;
        };
        let remaining = PyList::empty(py);
        for descriptor in existing.cast::<PyList>()?.iter() {
            let queue_id = descriptor.getattr(event_queue)?.getattr(id)?;
            if !expired.contains(queue_id)? {
                remaining.append(descriptor)?;
            }
        }
        if remaining.is_empty() {
            index.del_item(key)?;
        } else {
            index.set_item(key, remaining)?;
        }
    }
    Ok(())
}

type QueueIndex<'py> = (Bound<'py, PyDict>, Bound<'py, PyAny>);

#[pyfunction]
pub(crate) fn collect_event_queues<'py>(
    expired: &Bound<'py, PyAny>,
    users: QueueIndex<'py>,
    realms: QueueIndex<'py>,
    clients: &Bound<'py, PyDict>,
    web_reload_clients: &Bound<'py, PyDict>,
    hooks: &Bound<'py, PyList>,
) -> PyResult<()> {
    // Both indexes must reflect the surviving queues before any hook runs.
    prune_queue_index(&users.0, &users.1, expired)?;
    prune_queue_index(&realms.0, &realms.1, expired)?;
    let user_id = pyo3::intern!(clients.py(), "user_profile_id");
    for queue_id in expired.try_iter()? {
        let queue_id = queue_id?;
        if web_reload_clients.contains(&queue_id)? {
            web_reload_clients.del_item(&queue_id)?;
        }
        for hook in hooks.iter() {
            let client = clients
                .get_item(&queue_id)?
                .ok_or_else(|| PyKeyError::new_err(queue_id.clone().unbind()))?;
            let user = client.getattr(user_id)?;
            let is_last = !users.0.contains(&user)?;
            hook.call1((user, client, is_last))?;
        }
        clients.del_item(queue_id)?;
    }
    Ok(())
}

pub(super) fn plain_event<'a, 'py>(value: &'a Bound<'py, PyAny>) -> Option<&'a Bound<'py, PyDict>> {
    let event = value.cast_exact::<PyDict>().ok()?;
    event
        .iter()
        .all(|(key, _)| key.is_exact_instance_of::<PyString>())
        .then_some(event)
}

#[pyfunction]
pub(crate) fn classify_queued_event<'py>(
    py: Python<'py>,
    event: &Bound<'py, PyAny>,
) -> PyResult<Option<Bound<'py, PyString>>> {
    let Some(event) = plain_event(event) else {
        return Ok(None);
    };
    let Some(kind) = event.get_item("type")? else {
        return Ok(None);
    };
    let Ok(kind) = kind.cast_into_exact::<PyString>() else {
        return Ok(None);
    };
    if !kind.eq("update_message_flags") {
        return Ok(Some(kind));
    }
    let (Some(all), Some(flag), Some(op)) = (
        event.get_item("all")?,
        event.get_item("flag")?,
        event.get_item("operation")?,
    ) else {
        return Ok(None);
    };
    let (Ok(all), Ok(flag), Ok(op)) = (
        all.cast_exact::<PyBool>(),
        flag.cast_exact::<PyString>(),
        op.cast_exact::<PyString>(),
    ) else {
        return Ok(None);
    };
    let (Ok(flag), Ok(op)) = (flag.to_str(), op.to_str()) else {
        return Ok(None);
    };
    let key = flag_event_key(all.extract::<bool>()?, flag, op);
    Ok(Some(PyString::new(py, &key)))
}

#[pyfunction]
pub(crate) fn fold_queued_flag_event(
    previous: &Bound<'_, PyAny>,
    current: &Bound<'_, PyAny>,
) -> PyResult<bool> {
    let (Some(previous), Some(current)) = (plain_event(previous), plain_event(current)) else {
        return Ok(false);
    };
    let (Some(id), Some(existing), Some(additional)) = (
        current.get_item("id")?,
        previous.get_item("messages")?,
        current.get_item("messages")?,
    ) else {
        return Ok(false);
    };
    if !id.is_exact_instance_of::<PyInt>() {
        return Ok(false);
    }
    let (Ok(existing), Ok(additional)) = (
        existing.cast_exact::<PyList>(),
        additional.cast_exact::<PyList>(),
    ) else {
        return Ok(false);
    };

    previous.set_item("id", id)?;
    existing.call_method1("extend", (additional,))?;
    if let Some(timestamp) = current.get_item("timestamp")? {
        previous.set_item("timestamp", timestamp)?;
    }
    Ok(true)
}

fn safe_event_id(event: &Bound<'_, PyAny>) -> Option<i64> {
    let id = plain_event(event)?.get_item("id").ok()??;
    id.cast_exact::<PyInt>().ok()?.extract().ok()
}

#[pyfunction]
pub(crate) fn merge_queued_events<'py>(
    py: Python<'py>,
    queue: &Bound<'py, PyAny>,
    deque_type: &Bound<'py, PyAny>,
    virtual_events: &Bound<'py, PyAny>,
) -> PyResult<Option<Bound<'py, PyList>>> {
    let Ok(virtual_events) = virtual_events.cast_exact::<PyDict>() else {
        return Ok(None);
    };
    if !queue.get_type().is(deque_type) {
        return Ok(None);
    }

    let mut by_id = BTreeMap::new();
    for value in virtual_events.values().iter() {
        let Some(id) = safe_event_id(&value) else {
            return Ok(None);
        };
        by_id.insert(id, value);
    }

    let output = PyList::empty(py);
    let mut pending = by_id.into_iter().peekable();
    for event in queue.try_iter()? {
        let event = event?;
        let Some(id) = safe_event_id(&event) else {
            return Ok(None);
        };
        // Preserve the original queue order, even for restored queues
        // where IDs coincide. A real event goes before a virtual tie.
        while pending
            .peek()
            .is_some_and(|(virtual_id, _)| *virtual_id < id)
        {
            if let Some((_, value)) = pending.next() {
                output.append(value)?;
            }
        }
        output.append(event)?;
    }
    for (_, value) in pending {
        output.append(value)?;
    }
    Ok(Some(output))
}

/// Only standard virtual-event keys use this by default. Other keys can
/// have custom mapping lookup behavior in the Python reference.
#[pyfunction]
pub(crate) fn merge_prepared_queued_events<'py>(
    py: Python<'py>,
    queue: &Bound<'py, PyAny>,
    deque_type: &Bound<'py, PyAny>,
    virtual_events: &Bound<'py, PyAny>,
) -> PyResult<Option<Bound<'py, PyList>>> {
    if plain_event(virtual_events).is_none() {
        return Ok(None);
    }
    merge_queued_events(py, queue, deque_type, virtual_events)
}

#[pyfunction]
pub(crate) fn public_queued_events<'py>(
    events: &Bound<'py, PyAny>,
) -> PyResult<Option<Bound<'py, PyList>>> {
    let Ok(events) = events.cast_exact::<PyList>() else {
        return Ok(None);
    };
    let mut output = None;
    for (index, item) in events.iter().enumerate() {
        let Some(event) = plain_event(&item) else {
            return Ok(None);
        };
        let Some(kind) = event.get_item("type")? else {
            return Ok(None);
        };
        let Ok(kind) = kind.cast_exact::<PyString>() else {
            return Ok(None);
        };

        if kind.eq("message") {
            let public_events = output.get_or_insert_with(|| events.get_slice(0, index));
            if event.contains("internal_data")? {
                let public_event = event.copy()?;
                public_event.del_item("internal_data")?;
                public_events.append(public_event)?;
                continue;
            }
        }
        if let Some(output) = &output {
            output.append(item)?;
        }
    }
    Ok(Some(output.unwrap_or_else(|| events.clone())))
}

#[pyfunction]
pub(crate) fn acknowledge_queued_events(
    queue: &Bound<'_, PyAny>,
    deque_type: &Bound<'_, PyAny>,
    newest_pruned_id: &Bound<'_, PyAny>,
    through_id: &Bound<'_, PyAny>,
) -> PyResult<Option<(Option<i64>, &'static str)>> {
    if !queue.get_type().is(deque_type) {
        return Ok(None);
    }
    let Some(through_id) = through_id
        .cast_exact::<PyInt>()
        .ok()
        .and_then(|id| id.extract::<i64>().ok())
    else {
        return Ok(None);
    };
    let mut newest = if newest_pruned_id.is_none() {
        None
    } else {
        let Some(id) = newest_pruned_id
            .cast_exact::<PyInt>()
            .ok()
            .and_then(|id| id.extract::<i64>().ok())
        else {
            return Ok(None);
        };
        Some(id)
    };
    if newest.is_some_and(|id| through_id < id) {
        return Ok(Some((newest, "stale")));
    }

    // Validate the affected prefix before mutating the deque so unusual
    // restored data can be handled by the reference implementation.
    let mut count = 0;
    for event in queue.try_iter()? {
        let Some(id) = safe_event_id(&event?) else {
            return Ok(None);
        };
        if id > through_id {
            break;
        }
        newest = Some(id);
        count += 1;
    }
    for _ in 0..count {
        queue.call_method0("popleft")?;
    }

    // When the acknowledged ID is missing, Tornado still prunes the
    // events with lower IDs. Old dumps with no cursor may start empty.
    let result = acknowledgment(newest, through_id);
    Ok(Some((newest, result)))
}

#[pyfunction]
pub(crate) fn plan_prepared_queue_retry(
    event: &Bound<'_, PyAny>,
    limit: &Bound<'_, PyAny>,
) -> Option<(i64, bool)> {
    let event = plain_event(event)?;
    let limit = limit.cast_exact::<PyInt>().ok()?.extract::<i64>().ok()?;
    let attempts = match event.get_item("failed_tries").ok()? {
        None => 0,
        Some(value) => value.cast_exact::<PyInt>().ok()?.extract::<i64>().ok()?,
    };
    let next_attempts = attempts.checked_add(1)?;
    Some((next_attempts, next_attempts > limit))
}
