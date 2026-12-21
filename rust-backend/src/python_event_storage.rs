use std::sync::Arc;

use pyo3::{
    IntoPyObjectExt,
    prelude::*,
    types::{PyBool, PyDict, PyFloat, PyInt, PyList, PyString},
};

use crate::event_storage::{EventFields, EventStorage, EventValue, StoredEvent};

fn integer(value: &Bound<'_, PyAny>) -> Option<i64> {
    value.cast_exact::<PyInt>().ok()?.extract().ok()
}

fn from_python(value: &Bound<'_, PyAny>, depth: usize) -> Option<EventValue> {
    if depth > 64 {
        return None;
    }
    if value.is_none() {
        Some(EventValue::Null)
    } else if let Ok(value) = value.cast_exact::<PyBool>() {
        Some(EventValue::Bool(value.is_true()))
    } else if let Ok(value) = value.cast_exact::<PyInt>() {
        value
            .extract::<i64>()
            .map(EventValue::Signed)
            .or_else(|_| value.extract::<u64>().map(EventValue::Unsigned))
            .ok()
    } else if let Ok(value) = value.cast_exact::<PyFloat>() {
        Some(EventValue::Float(value.value()))
    } else if let Ok(value) = value.cast_exact::<PyString>() {
        Some(EventValue::Text(value.to_str().ok()?.to_owned()))
    } else if let Ok(value) = value.cast_exact::<PyList>() {
        let items: Option<Vec<_>> = value
            .iter()
            .map(|item| from_python(&item, depth + 1))
            .collect();
        Some(EventValue::List(items?))
    } else {
        Some(EventValue::Object(Arc::new(fields_from_python(
            value, depth, None,
        )?)))
    }
}

fn fields_from_python(
    value: &Bound<'_, PyAny>,
    depth: usize,
    prepared_message: Option<&PreparedEventStorageMessage>,
) -> Option<EventFields> {
    let dict = value.cast_exact::<PyDict>().ok()?;
    let fields = dict
        .iter()
        .map(|(key, value)| {
            let key = key.cast_exact::<PyString>().ok()?.to_str().ok()?;
            let prepared_message = prepared_message
                .filter(|message| key == "message" && value.is(message.source.bind(value.py())));
            let value = if let Some(message) = prepared_message {
                EventValue::Object(Arc::clone(&message.fields))
            } else {
                from_python(&value, depth + 1)?
            };
            Some((key.to_owned(), value))
        })
        .collect::<Option<_>>()?;
    Some(EventFields(fields))
}

fn to_python(py: Python<'_>, value: &EventValue) -> PyResult<Py<PyAny>> {
    match value {
        EventValue::Null => Ok(py.None()),
        EventValue::Bool(value) => value.into_py_any(py),
        EventValue::Signed(value) => value.into_py_any(py),
        EventValue::Unsigned(value) => value.into_py_any(py),
        EventValue::Float(value) => value.into_py_any(py),
        EventValue::Text(value) => value.into_py_any(py),
        EventValue::Object(fields) => Ok(fields_to_python(py, fields, false)?.into_any().unbind()),
        EventValue::List(values) => {
            let result = PyList::empty(py);
            for value in values {
                result.append(to_python(py, value)?)?;
            }
            Ok(result.into_any().unbind())
        }
    }
}

fn fields_to_python<'py>(
    py: Python<'py>,
    fields: &EventFields,
    omit_internal: bool,
) -> PyResult<Bound<'py, PyDict>> {
    let result = PyDict::new(py);
    for (key, value) in &fields.0 {
        if !omit_internal || key != "internal_data" {
            result.set_item(key, to_python(py, value)?)?;
        }
    }
    Ok(result)
}

fn queue_to_python<'py>(
    py: Python<'py>,
    storage: &EventStorage,
    include_internal: bool,
) -> PyResult<Bound<'py, PyList>> {
    let result = PyList::empty(py);
    for event in &storage.queue {
        result.append(fields_to_python(
            py,
            &event.fields,
            !include_internal && event.omit_internal(),
        )?)?;
    }
    Ok(result)
}

fn restore(snapshot: &Bound<'_, PyAny>) -> Option<EventStorage> {
    let snapshot = snapshot.cast_exact::<PyDict>().ok()?;
    let next_id = integer(&snapshot.get_item("next_event_id").ok()??)?;
    let cursor = match snapshot.get_item("newest_pruned_id").ok()? {
        Some(value) if !value.is_none() => Some(integer(&value)?),
        _ => None,
    };
    let queue = snapshot
        .get_item("queue")
        .ok()??
        .cast_exact::<PyList>()
        .ok()?
        .iter()
        .map(|event| StoredEvent::restore(fields_from_python(&event, 0, None)?))
        .collect::<Option<_>>()?;
    let virtual_events = if let Some(value) = snapshot.get_item("virtual_events").ok()? {
        value
            .cast_exact::<PyDict>()
            .ok()?
            .iter()
            .map(|(key, event)| {
                let key = key.cast_exact::<PyString>().ok()?.to_str().ok()?.to_owned();
                Some((
                    key,
                    StoredEvent::restore(fields_from_python(&event, 0, None)?)?,
                ))
            })
            .collect::<Option<_>>()?
    } else {
        Vec::new()
    };
    Some(EventStorage {
        next_id,
        cursor,
        queue,
        virtual_events,
    })
}

#[pyclass]
pub(crate) struct RustEventStorage(EventStorage);

#[pyclass(frozen)]
pub(crate) struct PreparedEventStorageMessage {
    source: Py<PyAny>,
    fields: Arc<EventFields>,
}

#[pyfunction]
pub(crate) fn prepare_event_storage_message(
    py: Python<'_>,
    message: &Bound<'_, PyAny>,
) -> PyResult<Option<Py<PreparedEventStorageMessage>>> {
    fields_from_python(message, 0, None)
        .map(|fields| {
            Py::new(
                py,
                PreparedEventStorageMessage {
                    source: message.clone().unbind(),
                    fields: Arc::new(fields),
                },
            )
        })
        .transpose()
}

#[pymethods]
impl RustEventStorage {
    #[pyo3(signature = (event, prepared_message=None))]
    fn push(
        &mut self,
        event: &Bound<'_, PyAny>,
        prepared_message: Option<PyRef<'_, PreparedEventStorageMessage>>,
    ) -> bool {
        fields_from_python(event, 0, prepared_message.as_deref())
            .and_then(|event| self.0.push(event))
            .is_some()
    }

    fn acknowledge(&mut self, cursor: &Bound<'_, PyAny>) -> Option<&'static str> {
        Some(self.0.acknowledge(integer(cursor)?))
    }

    fn empty(&self) -> bool {
        self.0.empty()
    }

    fn contents<'py>(
        &mut self,
        py: Python<'py>,
        include_internal: bool,
    ) -> PyResult<Bound<'py, PyList>> {
        self.0.merge();
        queue_to_python(py, &self.0, include_internal)
    }

    fn snapshot<'py>(&self, py: Python<'py>, id: &str) -> PyResult<Bound<'py, PyDict>> {
        let snapshot = PyDict::new(py);
        snapshot.set_item("id", id)?;
        snapshot.set_item("next_event_id", self.0.next_id)?;
        snapshot.set_item("queue", queue_to_python(py, &self.0, true)?)?;
        let virtual_events = PyDict::new(py);
        for (key, event) in &self.0.virtual_events {
            virtual_events.set_item(key, fields_to_python(py, &event.fields, false)?)?;
        }
        snapshot.set_item("virtual_events", virtual_events)?;
        if let Some(id) = self.0.cursor {
            snapshot.set_item("newest_pruned_id", id)?;
        }
        Ok(snapshot)
    }
}

#[pyfunction]
pub(crate) fn restore_event_storage(
    py: Python<'_>,
    snapshot: &Bound<'_, PyAny>,
) -> PyResult<Option<Py<RustEventStorage>>> {
    restore(snapshot)
        .map(|state| Py::new(py, RustEventStorage(state)))
        .transpose()
}
