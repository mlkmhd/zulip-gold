use pyo3::{
    prelude::*,
    types::{PyBool, PyDict, PyInt, PyList, PySequence, PySet, PyString, PyTuple, PyType},
};

use crate::python_event_queue::plain_event;

enum Capability {
    Any,
    StreamTyping,
    DeactivatedGroups(bool),
    ArchivedChannels,
}

fn str_field<'py>(event: &Bound<'py, PyDict>, key: &str) -> Option<Bound<'py, PyString>> {
    event.get_item(key).ok()??.cast_into_exact().ok()
}

enum NarrowTerm {
    Channel(String),
    Topic(String),
    Sender(String),
    Direct,
    Flag(&'static str, bool),
    Resolved,
}

#[pyclass(frozen, module = "_zulip_backend")]
pub(crate) struct EventNarrow {
    terms: Vec<NarrowTerm>,
    resolved_prefix: String,
}

#[pyfunction]
pub(crate) fn compile_event_narrow(
    specification: Vec<(String, String)>,
    resolved_prefix: String,
) -> Option<EventNarrow> {
    let mut terms = Vec::with_capacity(specification.len());
    for (operator, operand) in specification {
        terms.push(match (operator.as_str(), operand.as_str()) {
            ("channel" | "stream", _) => NarrowTerm::Channel(operand),
            ("topic", _) => NarrowTerm::Topic(operand),
            ("sender", _) => NarrowTerm::Sender(operand),
            ("is", "dm" | "private") => NarrowTerm::Direct,
            ("is", "starred") => NarrowTerm::Flag("starred", true),
            ("is", "unread") => NarrowTerm::Flag("read", false),
            ("is", "alerted" | "mentioned") => NarrowTerm::Flag("mentioned", true),
            ("is", "resolved") => NarrowTerm::Resolved,
            ("is", "followed") => return None,
            ("is", _) => continue,
            _ => return None,
        });
    }
    Some(EventNarrow {
        terms,
        resolved_prefix,
    })
}

fn matches_lower(value: Bound<'_, PyString>, expected: &str) -> Option<bool> {
    let actual = value.to_str().ok()?;
    if actual.is_ascii() && expected.is_ascii() {
        return Some(actual.eq_ignore_ascii_case(expected));
    }
    // Keep Python's Unicode lowercase rules and Unicode version.
    let lower = value
        .call_method0("lower")
        .ok()?
        .cast_into_exact::<PyString>()
        .ok()?;
    Some(lower.to_str().ok()? == expected)
}

fn message_topic<'py>(message: &Bound<'py, PyDict>) -> Option<Bound<'py, PyString>> {
    match message.get_item("topic").ok()? {
        Some(topic) => topic.cast_into_exact().ok(),
        None => str_field(message, "subject"),
    }
}

#[pymethods]
impl EventNarrow {
    fn matches(&self, message: &Bound<'_, PyAny>, flags: &Bound<'_, PyAny>) -> Option<bool> {
        let message = message.cast_exact::<PyDict>().ok()?;
        let flags = flags.cast_exact::<PyList>().ok()?;
        let kind_is = |kind| Some(str_field(message, "type")?.to_str().ok()? == kind);
        for term in &self.terms {
            let matches = match term {
                NarrowTerm::Channel(name) => {
                    kind_is("stream")?
                        && matches_lower(str_field(message, "display_recipient")?, name)?
                }
                NarrowTerm::Topic(name) => {
                    kind_is("stream")? && matches_lower(message_topic(message)?, name)?
                }
                NarrowTerm::Sender(email) => {
                    matches_lower(str_field(message, "sender_email")?, email)?
                }
                NarrowTerm::Direct => kind_is("private")?,
                NarrowTerm::Flag(flag, expected) => flags.contains(flag).ok()? == *expected,
                NarrowTerm::Resolved => {
                    kind_is("stream")?
                        && message_topic(message)?
                            .to_str()
                            .ok()?
                            .starts_with(&self.resolved_prefix)
                }
            };
            if !matches {
                return Some(false);
            }
        }
        Some(true)
    }
}

fn capability(event: &Bound<'_, PyDict>, kind: &str) -> Option<Capability> {
    match kind {
        "message" => None,
        "typing" if event.contains("stream_id").ok()? => Some(Capability::StreamTyping),
        "user_group" => match str_field(event, "op")?.to_str().ok()? {
            "remove" => Some(Capability::DeactivatedGroups(false)),
            "update" => {
                let data = event.get_item("data").ok()??;
                let data = plain_event(&data)?;
                Some(if data.contains("deactivated").ok()? {
                    Capability::DeactivatedGroups(true)
                } else {
                    Capability::Any
                })
            }
            _ => Some(Capability::Any),
        },
        "stream" if str_field(event, "op")?.to_str().ok()? == "update" => Some(
            if str_field(event, "property")?.to_str().ok()? == "is_archived" {
                Capability::ArchivedChannels
            } else {
                Capability::Any
            },
        ),
        _ => Some(Capability::Any),
    }
}

fn descriptor_list<'py>(
    index: &Bound<'py, PyDict>,
    key: &Bound<'py, PyAny>,
) -> Option<Option<Bound<'py, PyList>>> {
    key.cast_exact::<PyInt>().ok()?;
    let Some(value) = index.get_item(key).ok()? else {
        return Some(None);
    };
    Some(Some(value.cast_into_exact::<PyList>().ok()?))
}

fn client_supports(
    client: &Bound<'_, PyAny>,
    kind: &Bound<'_, PyString>,
    rule: &Capability,
) -> Option<bool> {
    let py = client.py();
    let types = client.getattr(pyo3::intern!(py, "event_types")).ok()?;
    if !types.is_none() {
        if !(types.is_exact_instance_of::<PyList>() || types.is_exact_instance_of::<PyTuple>()) {
            return None;
        }
        let types = types.cast::<PySequence>().ok()?;
        if !types.contains(kind).ok()?
            || (kind.to_str().ok()? == "muted_topics"
                && types.contains(pyo3::intern!(py, "user_topic")).ok()?)
        {
            return Some(false);
        }
    }
    let (field, expected) = match rule {
        Capability::Any => return Some(true),
        Capability::StreamTyping => (pyo3::intern!(py, "stream_typing_notifications"), true),
        Capability::DeactivatedGroups(value) => {
            (pyo3::intern!(py, "include_deactivated_groups"), *value)
        }
        Capability::ArchivedChannels => (pyo3::intern!(py, "archived_channels"), true),
    };
    let actual = client.getattr(field).ok()?;
    Some(actual.cast_exact::<PyBool>().ok()?.is_true() == expected)
}

#[pyfunction]
pub(crate) fn select_event_recipients<'py>(
    event: &Bound<'py, PyAny>,
    users: &Bound<'py, PyList>,
    user_clients: &Bound<'py, PyDict>,
    descriptor_type: &Bound<'py, PyType>,
) -> Option<Bound<'py, PyList>> {
    let event = plain_event(event)?;
    let kind = str_field(event, "type")?;
    let rule = capability(event, kind.to_str().ok()?)?;
    let selected = PyList::empty(event.py());
    for user in users.iter() {
        let Some(clients) = descriptor_list(user_clients, &user)? else {
            continue;
        };
        for client in clients.iter() {
            if !client.get_type().is(descriptor_type) {
                return None;
            }
            if client
                .getattr(pyo3::intern!(event.py(), "__dict__"))
                .ok()?
                .cast_exact::<PyDict>()
                .ok()?
                .contains(pyo3::intern!(event.py(), "accepts_event"))
                .ok()?
            {
                return None;
            }
            if client_supports(&client, &kind, &rule)? {
                selected.append(client).ok()?;
            }
        }
    }
    Some(selected)
}

fn optional_flag(event: &Bound<'_, PyDict>, key: &str) -> Option<bool> {
    let Some(flag) = event.get_item(key).ok()? else {
        return Some(false);
    };
    Some(flag.cast_exact::<PyBool>().ok()?.is_true())
}

fn add_message_targets<'py>(
    selected: &Bound<'py, PyDict>,
    clients: &Bound<'py, PyList>,
    flags: Option<&Bound<'py, PyAny>>,
    sender_queue: Option<&Bound<'py, PyString>>,
    descriptor_type: &Bound<'py, PyType>,
    guests: Option<&Bound<'py, PySet>>,
) -> Option<()> {
    let py = selected.py();
    for client in clients.iter() {
        if !client.get_type().is(descriptor_type) {
            return None;
        }
        if let Some(guests) = guests {
            let user = client.getattr(pyo3::intern!(py, "user_profile_id")).ok()?;
            user.cast_exact::<PyInt>().ok()?;
            if guests.contains(user).ok()? {
                continue;
            }
        }
        let queue = client.getattr(pyo3::intern!(py, "event_queue")).ok()?;
        let queue_id = queue.getattr(pyo3::intern!(py, "id")).ok()?;
        let queue_id = queue_id.cast_exact::<PyString>().ok()?;
        let is_sender = if let Some(sender) = sender_queue {
            queue_id.as_any().eq(sender).ok()?
        } else {
            false
        };
        let target = PyDict::new(py);
        target.set_item(pyo3::intern!(py, "client"), client).ok()?;
        let flags = flags
            .cloned()
            .unwrap_or_else(|| PyList::empty(py).into_any());
        target.set_item(pyo3::intern!(py, "flags"), flags).ok()?;
        target
            .set_item(pyo3::intern!(py, "is_sender"), is_sender)
            .ok()?;
        selected.set_item(queue_id, target).ok()?;
    }
    Some(())
}

#[pyfunction]
pub(crate) fn select_message_recipients<'py>(
    event: &Bound<'py, PyAny>,
    users: &Bound<'py, PyList>,
    user_clients: &Bound<'py, PyDict>,
    all_stream_clients: &Bound<'py, PyDict>,
    descriptor_type: &Bound<'py, PyType>,
) -> Option<Bound<'py, PyDict>> {
    let event = plain_event(event)?;
    let py = event.py();
    let sender = event.get_item("sender_queue_id").ok()?;
    let sender = match &sender {
        None => None,
        Some(value) if value.is_none() => None,
        Some(value) => Some(value.cast_exact::<PyString>().ok()?),
    };
    let selected = PyDict::new(py);
    if event.contains("stream_name").ok()? && !optional_flag(event, "invite_only")? {
        let realm = event.get_item("realm_id").ok()??;
        let web_public = optional_flag(event, "is_web_public")?;
        let guests = PySet::empty(py).ok()?;
        if let Some(users) = event.get_item("realm_guest_user_ids").ok()? {
            for user in users.cast_exact::<PyList>().ok()?.iter() {
                user.cast_exact::<PyInt>().ok()?;
                guests.add(user).ok()?;
            }
        }
        if let Some(clients) = descriptor_list(all_stream_clients, &realm)? {
            add_message_targets(
                &selected,
                &clients,
                None,
                sender,
                descriptor_type,
                (!web_public).then_some(&guests),
            )?;
        }
    }
    for user in users.iter() {
        let user = plain_event(&user)?;
        let user_id = user.get_item("id").ok()??;
        let Some(clients) = descriptor_list(user_clients, &user_id)? else {
            continue;
        };
        let flags = user
            .get_item("flags")
            .ok()?
            .unwrap_or_else(|| PyList::empty(py).into_any());
        add_message_targets(
            &selected,
            &clients,
            Some(&flags),
            sender,
            descriptor_type,
            None,
        )?;
    }
    Some(selected)
}
