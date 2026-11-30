//! Message payload assembly over ordinary Python dictionaries.

use std::collections::HashSet;

use pyo3::exceptions::PyKeyError;
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyFrozenSet, PyInt, PyList, PySet, PyString, PyTuple};

fn ordinary_dict<'a, 'py>(value: &'a Bound<'py, PyAny>) -> Option<&'a Bound<'py, PyDict>> {
    let dict = value.cast_exact::<PyDict>().ok()?;
    dict.keys()
        .iter()
        .all(|key| key.is_exact_instance_of::<PyString>())
        .then_some(dict)
}

fn optional_plain_string(value: Option<&Bound<'_, PyAny>>) -> bool {
    value.is_none_or(|item| item.is_none() || item.is_exact_instance_of::<PyString>())
}

const TOPIC_KEYS: [&str; 2] = ["prev_topic", "topic"];

fn ordinary_history(
    history: &Bound<'_, PyList>,
    allow_empty_topic: bool,
    plain_reply_links: bool,
) -> PyResult<bool> {
    for row in history.iter() {
        let Some(row) = ordinary_dict(&row) else {
            return Ok(false);
        };
        if !allow_empty_topic {
            for key in TOPIC_KEYS {
                if row
                    .get_item(key)?
                    .is_some_and(|value| !value.is_exact_instance_of::<PyString>())
                {
                    return Ok(false);
                }
            }
        }
        if row
            .get_item("prev_rendered_content_version")?
            .is_some_and(|value| !value.is_none() && !value.is_exact_instance_of::<PyInt>())
        {
            return Ok(false);
        }
        if plain_reply_links
            && !optional_plain_string(row.get_item("prev_rendered_content")?.as_ref())
        {
            return Ok(false);
        }
    }
    Ok(true)
}

fn plain_history<'py>(
    py: Python<'py>,
    history: &Bound<'py, PyList>,
    plain_reply_fields: &Bound<'py, PyAny>,
) -> PyResult<Bound<'py, PyList>> {
    let normalized = PyList::empty(py);
    for row in history.iter() {
        let row_dict = row.cast_exact::<PyDict>()?;
        let copy = row_dict.copy()?;
        let updates = plain_reply_fields.call1((&row, "prev_rendered_content"))?;
        copy.call_method1("update", (updates,))?;
        normalized.append(copy)?;
    }
    Ok(normalized)
}

fn trim_history(
    history: &Bound<'_, PyList>,
    allow_empty_topic: bool,
    empty_topic_fallback: &Bound<'_, PyString>,
) -> PyResult<()> {
    for row in history.iter() {
        let row = row.cast_exact::<PyDict>()?;
        if row.contains("prev_rendered_content_version")? {
            row.del_item("prev_rendered_content_version")?;
        }
        if !allow_empty_topic {
            for key in TOPIC_KEYS {
                if let Some(value) = row.get_item(key)?
                    && value.len()? == 0
                {
                    row.set_item(key, empty_topic_fallback)?;
                }
            }
        }
    }
    Ok(())
}

#[pyfunction]
#[pyo3(signature = (obj, apply_markdown, allow_empty_topic, empty_topic_fallback, plain_reply_fields))]
pub(crate) fn finalize_message_payload_content(
    py: Python<'_>,
    obj: &Bound<'_, PyAny>,
    apply_markdown: bool,
    allow_empty_topic: bool,
    empty_topic_fallback: &Bound<'_, PyString>,
    plain_reply_fields: Option<&Bound<'_, PyAny>>,
) -> PyResult<bool> {
    let Some(obj) = ordinary_dict(obj) else {
        return Ok(false);
    };
    // An overwritten custom object could run Python code during decref.
    if !optional_plain_string(obj.get_item("content_type")?.as_ref())
        || (apply_markdown && !optional_plain_string(obj.get_item("content")?.as_ref()))
    {
        return Ok(false);
    }
    let rendered = if apply_markdown {
        let Some(rendered) = obj.get_item("rendered_content")? else {
            return Ok(false);
        };
        Some(rendered)
    } else {
        None
    };
    let history = obj.get_item("edit_history")?;
    let history = match &history {
        Some(value) => match value.cast_exact::<PyList>() {
            Ok(history)
                if ordinary_history(history, allow_empty_topic, plain_reply_fields.is_some())? =>
            {
                Some(history)
            }
            _ => return Ok(false),
        },
        None => None,
    };
    if plain_reply_fields.is_some()
        && ((!optional_plain_string(rendered.as_ref()))
            || !optional_plain_string(obj.get_item("match_content")?.as_ref()))
    {
        return Ok(false);
    }

    // All declines precede mutation. Callback errors after this point
    // propagate exactly once rather than replaying the reference path.
    if let Some(rendered) = rendered {
        obj.set_item("content_type", "text/html")?;
        obj.set_item("content", rendered)?;
    } else {
        obj.set_item("content_type", "text/x-markdown")?;
    }

    if let Some(plain_reply_fields) = plain_reply_fields {
        let updates = if apply_markdown {
            plain_reply_fields.call1((obj, "content", "match_content"))?
        } else {
            plain_reply_fields.call1((obj, "match_content"))?
        };
        obj.call_method1("update", (updates,))?;
        if let Some(history) = history {
            let copied = plain_history(py, history, plain_reply_fields)?;
            obj.set_item("edit_history", &copied)?;
            trim_history(&copied, allow_empty_topic, empty_topic_fallback)?;
        }
    } else if let Some(history) = history {
        trim_history(history, allow_empty_topic, empty_topic_fallback)?;
    }
    Ok(true)
}

fn initialize_buckets<'py>(
    py: Python<'py>,
    messages: &Bound<'py, PyList>,
    field: &str,
) -> PyResult<()> {
    for message in messages.iter() {
        message
            .cast_exact::<PyDict>()?
            .set_item(field, PyList::empty(py))?;
    }
    Ok(())
}

fn assemble_annotations<'py>(
    py: Python<'py>,
    messages: &Bound<'py, PyAny>,
    annotations: &Bound<'py, PyAny>,
    field: &'static str,
    missing_message_allowed: bool,
    lazy_reaction_rows: bool,
) -> PyResult<Option<Bound<'py, PyDict>>> {
    let Ok(messages) = messages.cast_exact::<PyList>() else {
        return Ok(None);
    };
    let index = PyDict::new(py);
    for message in messages.iter() {
        let Some(message) = ordinary_dict(&message) else {
            return Ok(None);
        };
        // Indexing before initializing the buckets is safe only when an
        // existing bucket cannot trigger custom behavior when overwritten.
        if message.get_item(field)?.is_some_and(|existing| {
            !existing
                .cast_exact::<PyList>()
                .is_ok_and(|list| list.is_empty())
        }) {
            return Ok(None);
        }
        let Some(id) = message.get_item("id")? else {
            return Ok(None);
        };
        if !id.is_exact_instance_of::<PyInt>() {
            return Ok(None);
        }
        index.set_item(id, message)?;
    }

    if lazy_reaction_rows {
        // Django's validated Values QuerySet must not be evaluated before
        // the message buckets are initialized. Do not fall back after an
        // iteration, lookup, or append error on this path.
        initialize_buckets(py, messages, field)?;
        for annotation in annotations.try_iter()? {
            let annotation = annotation?;
            let message_id = annotation.get_item("message_id")?;
            let Some(message) = index.get_item(&message_id)? else {
                return Err(PyKeyError::new_err(message_id.unbind()));
            };
            message
                .get_item(field)?
                .call_method1("append", (annotation,))?;
        }
        return Ok(Some(index));
    }

    let Ok(annotations) = annotations.cast_exact::<PyList>() else {
        return Ok(None);
    };
    let mut attachments = Vec::with_capacity(annotations.len());
    for annotation in annotations.iter() {
        let Some(annotation) = ordinary_dict(&annotation) else {
            return Ok(None);
        };
        let Some(message_id) = annotation.get_item("message_id")? else {
            return Ok(None);
        };
        if !message_id.is_exact_instance_of::<PyInt>() {
            return Ok(None);
        }
        match index.get_item(message_id)? {
            Some(message) => attachments.push((message, annotation.clone())),
            None if missing_message_allowed => {}
            None => return Ok(None),
        }
    }

    initialize_buckets(py, messages, field)?;
    for (message, annotation) in attachments {
        let bucket = message
            .cast_exact::<PyDict>()?
            .get_item(field)?
            .ok_or_else(|| PyKeyError::new_err(field))?;
        bucket.cast_exact::<PyList>()?.append(annotation)?;
    }
    Ok(Some(index))
}

#[pyfunction]
#[pyo3(signature = (messages, reactions, lazy_values=false))]
pub(crate) fn assemble_message_reactions<'py>(
    py: Python<'py>,
    messages: &Bound<'py, PyAny>,
    reactions: &Bound<'py, PyAny>,
    lazy_values: bool,
) -> PyResult<Option<Bound<'py, PyList>>> {
    Ok(
        assemble_annotations(py, messages, reactions, "reactions", false, lazy_values)?
            .map(|index| index.values()),
    )
}

#[pyfunction]
pub(crate) fn assemble_message_submessages<'py>(
    py: Python<'py>,
    messages: &Bound<'py, PyAny>,
    submessages: &Bound<'py, PyAny>,
) -> PyResult<bool> {
    Ok(assemble_annotations(py, messages, submessages, "submessages", true, false)?.is_some())
}

const CACHE_FRAME_KEYS: [&str; 11] = [
    "id",
    "sender_id",
    "content",
    "recipient_type_id",
    "recipient_type",
    "recipient_id",
    "timestamp",
    "client",
    "subject",
    "sender_realm_id",
    "topic_links",
];

const REACTION_FIELDS: [(&str, &str); 4] = [
    ("emoji_name", "emoji_name"),
    ("emoji_code", "emoji_code"),
    ("reaction_type", "reaction_type"),
    ("user_profile_id", "user_id"),
];

fn reaction_payloads<'py>(
    py: Python<'py>,
    reactions: &Bound<'py, PyAny>,
) -> PyResult<Option<Bound<'py, PyList>>> {
    let Ok(reactions) = reactions.cast_exact::<PyList>() else {
        return Ok(None);
    };
    let result = PyList::empty(py);
    for reaction in reactions.iter() {
        let Some(row) = ordinary_dict(&reaction) else {
            return Ok(None);
        };
        let converted = PyDict::new(py);
        for (source, target) in REACTION_FIELDS {
            let Some(value) = row.get_item(source)? else {
                return Ok(None);
            };
            converted.set_item(target, value)?;
        }
        result.append(converted)?;
    }
    Ok(Some(result))
}

#[pyfunction]
#[pyo3(signature = (fields, edit, rendered_content, reactions, submessages))]
pub(crate) fn assemble_cached_message_frame<'py>(
    py: Python<'py>,
    fields: &Bound<'py, PyTuple>,
    edit: Option<&Bound<'py, PyTuple>>,
    rendered_content: &Bound<'py, PyAny>,
    reactions: &Bound<'py, PyAny>,
    submessages: &Bound<'py, PyAny>,
) -> PyResult<Option<Bound<'py, PyDict>>> {
    if fields.len() != CACHE_FRAME_KEYS.len() || edit.is_some_and(|pair| pair.len() != 2) {
        return Ok(None);
    }
    let content = fields.get_item(2)?;
    let Some(content) = content
        .cast_exact::<PyString>()
        .ok()
        .and_then(|text| text.to_str().ok())
    else {
        return Ok(None);
    };
    let is_me_message = content.starts_with("/me ");
    let Some(reactions) = reaction_payloads(py, reactions)? else {
        return Ok(None);
    };
    // Match the legacy dictionary insertion order so that cache serialization
    // produces the same bytes even though Python's dictionary equality ignores it.
    let result = PyDict::new(py);
    for (key, value) in CACHE_FRAME_KEYS.into_iter().zip(fields.iter()) {
        result.set_item(key, value)?;
    }
    if let Some(edit) = edit {
        result.set_item("last_edit_timestamp", edit.get_item(0)?)?;
        result.set_item("edit_history", edit.get_item(1)?)?;
    }
    result.set_item("rendered_content", rendered_content)?;
    result.set_item("is_me_message", is_me_message)?;
    result.set_item("reactions", reactions)?;
    result.set_item("submessages", submessages)?;
    Ok(Some(result))
}

enum MobileEvent<'py> {
    Message(Bound<'py, PyDict>, Bound<'py, PyDict>),
    Updated(Bound<'py, PyDict>),
    Unchanged,
}

fn preflight_mobile_event<'py>(event: &Bound<'py, PyAny>) -> PyResult<Option<MobileEvent<'py>>> {
    let Some(event) = ordinary_dict(event) else {
        return Ok(None);
    };
    let Some(event_type) = event.get_item("type")? else {
        return Ok(None);
    };
    let Some(event_type) = event_type
        .cast_exact::<PyString>()
        .ok()
        .and_then(|value| value.to_str().ok())
    else {
        return Ok(None);
    };
    match event_type {
        "message" => {
            let Some(message) = event.get_item("message")? else {
                return Ok(None);
            };
            let Some(message) = ordinary_dict(&message) else {
                return Ok(None);
            };
            let Some(content_type) = message.get_item("content_type")? else {
                return Ok(None);
            };
            let Some(content_type) = content_type
                .cast_exact::<PyString>()
                .ok()
                .and_then(|value| value.to_str().ok())
            else {
                return Ok(None);
            };
            if content_type != "text/html" {
                return Ok(Some(MobileEvent::Unchanged));
            }
            if !optional_plain_string(message.get_item("content")?.as_ref()) {
                return Ok(None);
            }
            Ok(Some(MobileEvent::Message(event.clone(), message.clone())))
        }
        "update_message" | "url_embed_data" => {
            if !optional_plain_string(event.get_item("rendered_content")?.as_ref())
                || !optional_plain_string(event.get_item("orig_rendered_content")?.as_ref())
            {
                return Ok(None);
            }
            Ok(Some(MobileEvent::Updated(event.clone())))
        }
        _ => Ok(Some(MobileEvent::Unchanged)),
    }
}

#[pyfunction]
pub(crate) fn adapt_mobile_message_events<'py>(
    events: &Bound<'py, PyAny>,
    plain_reply_fields: &Bound<'py, PyAny>,
) -> PyResult<bool> {
    let Ok(events) = events.cast_exact::<PyList>() else {
        return Ok(false);
    };
    let mut plan = Vec::with_capacity(events.len());
    for event in events.iter() {
        let Some(step) = preflight_mobile_event(&event)? else {
            return Ok(false);
        };
        plan.push(step);
    }

    for (index, event) in plan.into_iter().enumerate() {
        match event {
            MobileEvent::Message(event, message) => {
                let fields = plain_reply_fields.call1((&message, "content"))?;
                if fields.is_truthy()? {
                    let next_event = event.copy()?;
                    let next_message = message.copy()?;
                    next_message.call_method1("update", (fields,))?;
                    next_event.set_item("message", next_message)?;
                    events.set_item(index, next_event)?;
                }
            }
            MobileEvent::Updated(event) => {
                let fields = plain_reply_fields.call1((
                    &event,
                    "rendered_content",
                    "orig_rendered_content",
                ))?;
                if fields.is_truthy()? {
                    let next = event.copy()?;
                    next.call_method1("update", (fields,))?;
                    events.set_item(index, next)?;
                }
            }
            MobileEvent::Unchanged => {}
        }
    }
    Ok(true)
}

/// Label receipt masks already chosen by Django; it also supplies the
/// ordered public labels and leaves internal flag positions empty.
/// Wrap selected and rendered messages; no selection or HTTP work is done here.
#[pyfunction]
pub(crate) fn assemble_prepared_message_fetch_response<'py>(
    py: Python<'py>,
    messages: &Bound<'py, PyAny>,
    status: (bool, bool, bool, bool),
    anchor: &Bound<'py, PyAny>,
    explicit_ids: bool,
) -> PyResult<Option<Bound<'py, PyDict>>> {
    if !messages.is_exact_instance_of::<PyList>()
        || (!anchor.is_none() && !anchor.is_exact_instance_of::<PyInt>())
    {
        return Ok(None);
    }
    let (history_limited, found_anchor, found_oldest, found_newest) = status;
    let data = PyDict::new(py);
    data.set_item("messages", messages)?;
    data.set_item("result", "success")?;
    data.set_item("msg", "")?;
    if explicit_ids {
        data.set_item("history_limited", history_limited)?;
        data.set_item("found_anchor", false)?;
        data.set_item("found_oldest", false)?;
        data.set_item("found_newest", false)?;
    } else {
        data.set_item("found_anchor", found_anchor)?;
        data.set_item("found_oldest", found_oldest)?;
        data.set_item("found_newest", found_newest)?;
        data.set_item("history_limited", history_limited)?;
        data.set_item("anchor", anchor)?;
    }
    Ok(Some(data))
}

/// Label only the identifiers Django has already selected.
#[pyfunction]
pub(crate) fn fill_prepared_fetch_default_labels(
    ids: &Bound<'_, PyAny>,
    flags: &Bound<'_, PyAny>,
    historical: bool,
) -> PyResult<bool> {
    let (Ok(ids), Ok(flags)) = (ids.cast_exact::<PyList>(), flags.cast_exact::<PyDict>()) else {
        return Ok(false);
    };
    if ids.iter().any(|id| !id.is_exact_instance_of::<PyInt>())
        || flags
            .iter()
            .any(|(id, _)| !id.is_exact_instance_of::<PyInt>())
    {
        return Ok(false);
    }
    let labels: &[&str] = if historical {
        &["read", "historical"]
    } else {
        &["read"]
    };
    for id in ids.iter() {
        if !flags.contains(&id)? {
            flags.set_item(id, PyList::new(flags.py(), labels.iter().copied())?)?;
        }
    }
    Ok(true)
}

#[pyfunction]
pub(crate) fn label_user_message_flags<'py>(
    py: Python<'py>,
    records: &Bound<'py, PyAny>,
    labels: &Bound<'py, PyAny>,
) -> PyResult<Option<Bound<'py, PyDict>>> {
    project_user_message_receipts(py, records, labels, None)
}

#[pyfunction]
pub(crate) fn project_selected_message_receipts<'py>(
    py: Python<'py>,
    rows: &Bound<'py, PyAny>,
    labels: &Bound<'py, PyAny>,
) -> PyResult<Option<(Bound<'py, PyList>, Bound<'py, PyDict>)>> {
    let ids = PyList::empty(py);
    Ok(project_user_message_receipts(py, rows, labels, Some(&ids))?.map(|flags| (ids, flags)))
}

fn project_user_message_receipts<'py>(
    py: Python<'py>,
    records: &Bound<'py, PyAny>,
    labels: &Bound<'py, PyAny>,
    ordered_ids: Option<&Bound<'py, PyList>>,
) -> PyResult<Option<Bound<'py, PyDict>>> {
    let (Ok(records), Ok(labels)) = (
        records.cast_exact::<PyList>(),
        labels.cast_exact::<PyTuple>(),
    ) else {
        return Ok(None);
    };
    if labels.len() > u64::BITS as usize {
        return Ok(None);
    }
    let mut names = Vec::with_capacity(labels.len());
    for name in labels.iter() {
        if name.is_none() {
            names.push(None);
        } else {
            let Ok(name) = name.cast_into_exact::<PyString>() else {
                return Ok(None);
            };
            names.push(Some(name));
        }
    }

    let result = PyDict::new(py);
    for record in records.iter() {
        let Ok(record) = record.cast_exact::<PyTuple>() else {
            return Ok(None);
        };
        if record.len() < 2 || (ordered_ids.is_none() && record.len() != 2) {
            return Ok(None);
        }
        let id = record.get_item(0)?;
        if !id.is_exact_instance_of::<PyInt>() {
            return Ok(None);
        }
        let mask = record.get_item(1)?;
        let Ok(mask) = mask.cast_exact::<PyInt>() else {
            return Ok(None);
        };
        let Ok(mut remaining) = mask.extract::<u64>() else {
            return Ok(None);
        };
        let public = PyList::empty(py);
        while remaining != 0 {
            let bit = remaining.trailing_zeros() as usize;
            if let Some(Some(name)) = names.get(bit) {
                public.append(name)?;
            }
            remaining &= remaining - 1;
        }
        if let Some(ids) = ordered_ids {
            ids.append(&id)?;
        }
        result.set_item(id, public)?;
    }
    Ok(Some(result))
}

fn edit_set(value: &Bound<'_, PyAny>) -> Option<HashSet<i64>> {
    fn exact_int(value: Bound<'_, PyAny>) -> Option<i64> {
        value.cast_exact::<PyInt>().ok()?.extract().ok()
    }
    if let Ok(set) = value.cast_exact::<PySet>() {
        return set.iter().map(exact_int).collect();
    }
    if let Ok(set) = value.cast_exact::<PyFrozenSet>() {
        return set.iter().map(exact_int).collect();
    }
    None
}

/// Plan only changes to the four rendering-derived bits. Django retains
/// the actual receipt objects, chooses their inputs, and applies saves.
#[pyfunction]
pub(crate) fn plan_user_message_flag_deltas(
    rows: &Bound<'_, PyAny>,
    masks: (u64, u64, u64, u64),
    membership: (Bound<'_, PyAny>, Bound<'_, PyAny>, Bound<'_, PyAny>),
    stream_mention: bool,
) -> PyResult<Option<Vec<(usize, u64)>>> {
    let (alert_bit, mention_bit, stream_bit, topic_bit) = masks;
    let affected = alert_bit | mention_bit | stream_bit | topic_bit;
    if affected.count_ones() != 4
        || ![alert_bit, mention_bit, stream_bit, topic_bit]
            .into_iter()
            .all(u64::is_power_of_two)
    {
        return Ok(None);
    }
    let (Ok(rows), Some(alert), Some(mention), Some(topic)) = (
        rows.cast_exact::<PyList>(),
        edit_set(&membership.0),
        edit_set(&membership.1),
        edit_set(&membership.2),
    ) else {
        return Ok(None);
    };
    let mut seen = HashSet::with_capacity(rows.len());
    let mut result = Vec::new();
    for (index, row) in rows.iter().enumerate() {
        let Ok(row) = row.cast_exact::<PyTuple>() else {
            return Ok(None);
        };
        if row.len() != 2 {
            return Ok(None);
        }
        let (id, flags) = (row.get_item(0)?, row.get_item(1)?);
        let (Ok(id), Ok(flags)) = (id.cast_exact::<PyInt>(), flags.cast_exact::<PyInt>()) else {
            return Ok(None);
        };
        let (Ok(id), Ok(flags)) = (id.extract::<i64>(), flags.extract::<u64>()) else {
            return Ok(None);
        };
        if !seen.insert(id) {
            return Ok(None);
        }
        let mut wanted = 0;
        if alert.contains(&id) {
            wanted |= alert_bit;
        }
        if mention.contains(&id) {
            wanted |= mention_bit;
        }
        if stream_mention {
            wanted |= stream_bit;
        }
        if topic.contains(&id) {
            wanted |= topic_bit;
        }
        let delta = (flags & affected) ^ wanted;
        if delta != 0 {
            result.push((index, delta));
        }
    }
    Ok(Some(result))
}

/// Calculate receipt flags for the ordered recipients Django already
/// selected. Zero-mask receipt omission and all writes stay in Django.
#[pyfunction]
pub(crate) fn plan_new_user_message_masks(
    ids: &Bound<'_, PyAny>,
    base: u64,
    masks: (u64, u64, u64, u64),
    membership: (
        Bound<'_, PyAny>,
        Bound<'_, PyAny>,
        Bound<'_, PyAny>,
        Bound<'_, PyAny>,
    ),
    limit_unread: Option<&Bound<'_, PyAny>>,
) -> PyResult<Option<Vec<u64>>> {
    let (Ok(ids), Some(mark_read), Some(mentions), Some(alerts), Some(topics)) = (
        ids.cast_exact::<PyList>(),
        edit_set(&membership.0),
        edit_set(&membership.1),
        edit_set(&membership.2),
        edit_set(&membership.3),
    ) else {
        return Ok(None);
    };
    let limit_unread = if let Some(limit_unread) = limit_unread {
        let Some(limit) = edit_set(limit_unread) else {
            return Ok(None);
        };
        Some(limit)
    } else {
        None
    };
    let (read_bit, mention_bit, alert_bit, topic_bit) = masks;
    let mut result = Vec::with_capacity(ids.len());
    for id in ids.iter() {
        let Ok(id) = id.cast_exact::<PyInt>() else {
            return Ok(None);
        };
        let Ok(id) = id.extract::<i64>() else {
            return Ok(None);
        };
        let mut flags = base;
        if mark_read.contains(&id)
            || limit_unread
                .as_ref()
                .is_some_and(|limit| !limit.contains(&id))
        {
            flags |= read_bit;
        }
        if mentions.contains(&id) {
            flags |= mention_bit;
        }
        if alerts.contains(&id) {
            flags |= alert_bit;
        }
        if topics.contains(&id) {
            flags |= topic_bit;
        }
        result.push(flags);
    }
    Ok(Some(result))
}
