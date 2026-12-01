use pyo3::prelude::*;
use pyo3::types::{PyBool, PyDict, PyInt, PyList, PySet, PyString, PyTuple};

use crate::channel_traffic::average_weekly_messages;

fn plain_row<'a, 'py>(value: &'a Bound<'py, PyAny>) -> Option<&'a Bound<'py, PyDict>> {
    let row = value.cast_exact::<PyDict>().ok()?;
    row.iter()
        .all(|(key, _)| key.is_exact_instance_of::<PyString>())
        .then_some(row)
}

#[pyfunction]
pub(crate) fn assemble_channel_subscription<'py>(
    py: Python<'py>,
    subscription: &Bound<'py, PyAny>,
    stream: &Bound<'py, PyAny>,
) -> PyResult<Option<Bound<'py, PyDict>>> {
    let (Some(subscription), Some(stream)) = (plain_row(subscription), plain_row(stream)) else {
        return Ok(None);
    };
    let Some(muted) = subscription.get_item("is_muted")? else {
        return Ok(None);
    };
    let Ok(muted) = muted.cast_exact::<PyBool>() else {
        return Ok(None);
    };
    let muted = muted.extract::<bool>()?;
    let output = PyDict::new(py);
    for field in SUBSCRIPTION_FIELDS {
        let row = match field {
            "in_home_view" => {
                output.set_item(field, !muted)?;
                continue;
            }
            "audible_notifications"
            | "color"
            | "desktop_notifications"
            | "email_notifications"
            | "is_muted"
            | "pin_to_top"
            | "push_notifications"
            | "wildcard_mentions_notify" => subscription,
            _ => stream,
        };
        let Some(value) = row.get_item(field)? else {
            return Ok(None);
        };
        output.set_item(field, value)?;
    }
    Ok(Some(output))
}

#[pyfunction]
pub(crate) fn build_prepared_subscription_add_event_row<'py>(
    py: Python<'py>,
    subscription: &Bound<'py, PyAny>,
    stream: &Bound<'py, PyAny>,
    roster: &Bound<'py, PyAny>,
    model: &Bound<'py, PyAny>,
) -> PyResult<Option<Bound<'py, PyAny>>> {
    if plain_row(stream).is_none() || roster.cast_exact::<PyList>().is_err() {
        return Ok(None);
    }
    let settings = PyDict::new(py);
    for field in [
        "audible_notifications",
        "color",
        "desktop_notifications",
        "email_notifications",
        "is_muted",
        "pin_to_top",
        "push_notifications",
        "wildcard_mentions_notify",
    ] {
        settings.set_item(field, subscription.getattr(field)?)?;
    }
    let Some(payload) = assemble_channel_subscription(py, settings.as_any(), stream)? else {
        return Ok(None);
    };
    payload.set_item("subscribers", roster)?;
    Ok(Some(model.call((), Some(&payload))?))
}

type RemovedSubscriptions<'py> = (Bound<'py, PyDict>, Bound<'py, PyDict>);

#[pyfunction]
pub(crate) fn index_prepared_removed_subscriptions<'py>(
    py: Python<'py>,
    rows: &Bound<'py, PyAny>,
    user_model: &Bound<'py, PyAny>,
    stream_model: &Bound<'py, PyAny>,
) -> PyResult<Option<RemovedSubscriptions<'py>>> {
    let Ok(rows) = rows.cast_exact::<PyList>() else {
        return Ok(None);
    };
    let user_by_stream = PyDict::new(py);
    let streams_by_user = PyDict::new(py);
    let id = pyo3::intern!(py, "id");
    for row in rows.iter() {
        let Ok(pair) = row.cast_exact::<PyTuple>() else {
            return Ok(None);
        };
        if pair.len() != 2 {
            return Ok(None);
        }
        let user = pair.get_item(0)?;
        let stream = pair.get_item(1)?;
        if !user.get_type().is(user_model) || !stream.get_type().is(stream_model) {
            return Ok(None);
        }
        let user_id = user.getattr(id)?;
        let stream_id = stream.getattr(id)?;
        if !user_id.is_exact_instance_of::<PyInt>() || !stream_id.is_exact_instance_of::<PyInt>() {
            return Ok(None);
        }
        if let Some(selected) = streams_by_user.get_item(&user_id)? {
            selected.cast::<PyList>()?.append(stream)?;
        } else {
            streams_by_user.set_item(&user_id, PyList::new(py, [stream])?)?;
        }
        if let Some(selected) = user_by_stream.get_item(&stream_id)? {
            selected.cast::<PySet>()?.add(user_id)?;
        } else {
            user_by_stream.set_item(stream_id, PySet::new(py, [user_id])?)?;
        }
    }
    Ok(Some((user_by_stream, streams_by_user)))
}

#[pyfunction]
pub(crate) fn build_prepared_subscription_remove_event_rows<'py>(
    py: Python<'py>,
    streams: &Bound<'py, PyAny>,
    stream_model: &Bound<'py, PyAny>,
    event_model: &Bound<'py, PyAny>,
) -> PyResult<Option<Bound<'py, PyList>>> {
    let Ok(streams) = streams.cast_exact::<PyList>() else {
        return Ok(None);
    };
    let mut prepared = Vec::with_capacity(streams.len());
    let name = pyo3::intern!(py, "name");
    let stream_id = pyo3::intern!(py, "stream_id");
    let id = pyo3::intern!(py, "id");
    for stream in streams.iter() {
        if !stream.get_type().is(stream_model) {
            return Ok(None);
        }
        let row = PyDict::new(py);
        row.set_item(name, stream.getattr(name)?)?;
        row.set_item(stream_id, stream.getattr(id)?)?;
        prepared.push(row);
    }
    let output = PyList::empty(py);
    for row in &prepared {
        output.append(event_model.call((), Some(row))?)?;
    }
    Ok(Some(output))
}

#[pyfunction]
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_prepared_subscription_audit_rows<'py>(
    py: Python<'py>,
    model: &Bound<'py, PyAny>,
    info_type: &Bound<'py, PyAny>,
    batches: &Bound<'py, PyAny>,
    realm: &Bound<'py, PyAny>,
    actor: &Bound<'py, PyAny>,
    event_time: &Bound<'py, PyAny>,
    last_message: &Bound<'py, PyAny>,
) -> PyResult<Option<Bound<'py, PyList>>> {
    let Ok(batches) = batches.cast_exact::<PyList>() else {
        return Ok(None);
    };
    let mut prepared = Vec::new();
    for batch in batches.iter() {
        let Ok(pair) = batch.cast_exact::<PyTuple>() else {
            return Ok(None);
        };
        if pair.len() != 2 {
            return Ok(None);
        }
        let event_type = pair.get_item(0)?;
        let rows = pair.get_item(1)?;
        let Ok(rows) = rows.cast_exact::<PyList>() else {
            return Ok(None);
        };
        for row in rows.iter() {
            if !row.get_type().is(info_type) {
                return Ok(None);
            }
            prepared.push((event_type.clone(), row));
        }
    }

    let output = PyList::empty(py);
    let common = [
        (pyo3::intern!(py, "acting_user"), actor),
        (pyo3::intern!(py, "event_last_message_id"), last_message),
        (pyo3::intern!(py, "event_time"), event_time),
    ];
    let user_key = pyo3::intern!(py, "user");
    let stream_key = pyo3::intern!(py, "stream");
    let realm_key = pyo3::intern!(py, "realm");
    for (event_type, row) in prepared {
        let user = row.getattr(user_key)?;
        let row_realm = if realm.is_none() {
            user.getattr(realm_key)?
        } else {
            realm.clone()
        };
        let kwargs = PyDict::new(py);
        kwargs.set_item(realm_key, row_realm)?;
        for (key, value) in common {
            kwargs.set_item(key, value)?;
        }
        kwargs.set_item(pyo3::intern!(py, "modified_user"), user)?;
        kwargs.set_item(
            pyo3::intern!(py, "modified_stream"),
            row.getattr(stream_key)?,
        )?;
        kwargs.set_item(pyo3::intern!(py, "event_type"), event_type)?;
        output.append(model.call((), Some(&kwargs))?)?;
    }
    Ok(Some(output))
}

type OwnSubscriptionBatch<'py> = (Vec<Bound<'py, PyDict>>, Vec<i64>);

// Django selects the active rows and is still responsible for all subscriber
// authorization and data access. The count is from its original classifier's
// stream read, not a second view of the count or an independent policy input.
#[pyfunction]
pub(crate) fn assemble_own_subscription_batch<'py>(
    py: Python<'py>,
    rows: &Bound<'py, PyAny>,
    partial: bool,
    threshold: &Bound<'py, PyAny>,
) -> PyResult<Option<OwnSubscriptionBatch<'py>>> {
    let Ok(rows) = rows.cast_exact::<PyList>() else {
        return Ok(None);
    };
    let threshold = if partial {
        let Some(threshold) = strict_integer(threshold) else {
            return Ok(None);
        };
        Some(threshold)
    } else {
        None
    };
    let mut payload = Vec::with_capacity(rows.len());
    let mut partial_ids = Vec::new();
    for row in rows.iter() {
        let Ok(row) = row.cast_exact::<PyTuple>() else {
            return Ok(None);
        };
        if row.len() != 3 {
            return Ok(None);
        }
        let Some(item) = assemble_channel_subscription(py, &row.get_item(0)?, &row.get_item(1)?)?
        else {
            return Ok(None);
        };
        let Some(name) = item.get_item("name")? else {
            return Ok(None);
        };
        let Ok(name) = name.cast_exact::<PyString>() else {
            return Ok(None);
        };
        let Ok(name) = name.to_str() else {
            return Ok(None);
        };
        if let Some(threshold) = threshold {
            let count = row.get_item(2)?;
            if !count.is_none() {
                let Some(count) = strict_integer(&count) else {
                    return Ok(None);
                };
                if count >= threshold {
                    let Some(id) = item.get_item("stream_id")? else {
                        return Ok(None);
                    };
                    let Some(id) = strict_integer(&id) else {
                        return Ok(None);
                    };
                    partial_ids.push(id);
                }
            }
        }
        payload.push((name.to_owned(), item));
    }
    payload.sort_by(|left, right| left.0.cmp(&right.0));
    Ok(Some((
        payload.into_iter().map(|(_, item)| item).collect(),
        partial_ids,
    )))
}

fn strict_integer(value: &Bound<'_, PyAny>) -> Option<i64> {
    value.cast_exact::<PyInt>().ok()?.extract().ok()
}

#[pyfunction]
pub(crate) fn calculate_weekly_channel_traffic(
    age: &Bound<'_, PyAny>,
    traffic: &Bound<'_, PyAny>,
) -> Option<(Option<i128>,)> {
    let age = age.cast_exact::<PyInt>().ok()?.extract::<i64>().ok()?;
    let traffic = traffic.cast_exact::<PyInt>().ok()?.extract::<i64>().ok()?;
    Some((average_weekly_messages(age, traffic),))
}

const SUBSCRIPTION_FIELDS: [&str; 41] = [
    "audible_notifications",
    "can_add_subscribers_group",
    "can_administer_channel_group",
    "can_create_topic_group",
    "can_delete_any_message_group",
    "can_delete_own_message_group",
    "can_move_messages_out_of_channel_group",
    "can_move_messages_within_channel_group",
    "can_send_message_group",
    "can_remove_subscribers_group",
    "can_resolve_topics_group",
    "can_subscribe_group",
    "color",
    "creator_id",
    "date_created",
    "default_push_notifications",
    "description",
    "desktop_notifications",
    "email_notifications",
    "first_message_id",
    "folder_id",
    "icon_url",
    "is_recently_active",
    "history_public_to_subscribers",
    "in_home_view",
    "invite_only",
    "is_announcement_only",
    "is_archived",
    "is_muted",
    "is_web_public",
    "message_retention_days",
    "name",
    "pin_to_top",
    "push_notifications",
    "rendered_description",
    "stream_id",
    "stream_post_policy",
    "stream_weekly_traffic",
    "subscriber_count",
    "topics_policy",
    "wildcard_mentions_notify",
];

const PREPARED_CHANNEL_GROUP_FIELDS: [&str; 11] = [
    "can_add_subscribers_group",
    "can_administer_channel_group",
    "can_create_topic_group",
    "can_delete_any_message_group",
    "can_delete_own_message_group",
    "can_move_messages_out_of_channel_group",
    "can_move_messages_within_channel_group",
    "can_send_message_group",
    "can_remove_subscribers_group",
    "can_resolve_topics_group",
    "can_subscribe_group",
];

#[pyfunction]
pub(crate) fn assemble_prepared_never_subscribed_channel<'py>(
    py: Python<'py>,
    raw: &Bound<'py, PyAny>,
    recent_traffic: &Bound<'py, PyAny>,
    anonymous_membership: &Bound<'py, PyAny>,
    admins_policy: &Bound<'py, PyAny>,
    callbacks: &Bound<'py, PyTuple>,
) -> PyResult<Option<Bound<'py, PyDict>>> {
    let Some(raw) = prepared_channel_source(raw, callbacks)? else {
        return Ok(None);
    };

    let snapshot = raw.copy()?;
    let field = |key: &str| {
        snapshot
            .get_item(key)?
            .ok_or_else(|| pyo3::exceptions::PyKeyError::new_err(key.to_owned()))
    };
    let stream_id = field("id")?;
    let created = field("date_created")?;
    let date_created = callbacks.get_item(0)?.call1((&created,))?;
    let weekly = if recent_traffic.is_none() {
        py.None().into_bound(py)
    } else {
        callbacks
            .get_item(1)?
            .call1((&stream_id, &created, recent_traffic))?
    };
    let setting = callbacks.get_item(2)?;
    let output = PyDict::new(py);
    for name in PREPARED_CHANNEL_GROUP_FIELDS {
        output.set_item(
            name,
            setting.call1((field(&format!("{name}_id"))?, anonymous_membership))?,
        )?;
    }
    let policy = field("stream_post_policy")?;
    let announcement = policy.eq(admins_policy)?;
    append_prepared_channel_fields(
        &output,
        &snapshot,
        field("creator_id")?,
        date_created,
        weekly,
        announcement,
        &callbacks.get_item(3)?,
    )?;
    Ok(Some(output))
}

fn prepared_channel_source<'a, 'py>(
    raw: &'a Bound<'py, PyAny>,
    callbacks: &Bound<'py, PyTuple>,
) -> PyResult<Option<&'a Bound<'py, PyDict>>> {
    let Some(raw) = plain_row(raw) else {
        return Ok(None);
    };
    const REQUIRED: [&str; 19] = [
        "creator_id",
        "date_created",
        "default_push_notifications",
        "description",
        "first_message_id",
        "folder_id",
        "history_public_to_subscribers",
        "icon_key",
        "id",
        "invite_only",
        "is_recently_active",
        "is_web_public",
        "message_retention_days",
        "name",
        "rendered_description",
        "stream_post_policy",
        "subscriber_count",
        "topics_policy",
        "deactivated",
    ];
    if callbacks.len() != 4 {
        return Ok(None);
    }
    for key in REQUIRED {
        if !raw.contains(key)? {
            return Ok(None);
        }
    }
    for setting in PREPARED_CHANNEL_GROUP_FIELDS {
        if !raw.contains(format!("{setting}_id"))? {
            return Ok(None);
        }
    }

    Ok(Some(raw))
}

fn prepared_channel_field<'py>(
    raw: &Bound<'py, PyDict>,
    name: &str,
) -> PyResult<Bound<'py, PyAny>> {
    raw.get_item(name)?
        .ok_or_else(|| pyo3::exceptions::PyKeyError::new_err(name.to_owned()))
}

fn append_prepared_channel_fields<'py>(
    output: &Bound<'py, PyDict>,
    raw: &Bound<'py, PyDict>,
    creator_id: Bound<'py, PyAny>,
    date_created: Bound<'py, PyAny>,
    weekly: Bound<'py, PyAny>,
    announcement: bool,
    icon: &Bound<'py, PyAny>,
) -> PyResult<()> {
    let field = |name| prepared_channel_field(raw, name);
    output.set_item("creator_id", creator_id)?;
    output.set_item("date_created", date_created)?;
    for key in [
        "default_push_notifications",
        "description",
        "first_message_id",
        "folder_id",
    ] {
        output.set_item(key, field(key)?)?;
    }
    output.set_item("icon_url", icon.call1((field("id")?, field("icon_key")?))?)?;
    for key in ["history_public_to_subscribers", "invite_only"] {
        output.set_item(key, field(key)?)?;
    }
    output.set_item("is_announcement_only", announcement)?;
    output.set_item("is_archived", field("deactivated")?)?;
    for key in [
        "is_recently_active",
        "is_web_public",
        "message_retention_days",
        "name",
        "rendered_description",
    ] {
        output.set_item(key, field(key)?)?;
    }
    output.set_item("stream_id", field("id")?)?;
    output.set_item("stream_post_policy", field("stream_post_policy")?)?;
    output.set_item("stream_weekly_traffic", weekly)?;
    output.set_item("subscriber_count", field("subscriber_count")?)?;
    output.set_item("topics_policy", field("topics_policy")?)?;
    Ok(())
}

#[pyfunction]
pub(crate) fn assemble_prepared_channel_api_row<'py>(
    py: Python<'py>,
    raw: &Bound<'py, PyAny>,
    recent_traffic: &Bound<'py, PyAny>,
    anonymous_membership: &Bound<'py, PyAny>,
    admins_policy: &Bound<'py, PyAny>,
    callbacks: &Bound<'py, PyTuple>,
) -> PyResult<Option<Bound<'py, PyDict>>> {
    let Some(raw) = prepared_channel_source(raw, callbacks)? else {
        return Ok(None);
    };
    let field = |name: &str| prepared_channel_field(raw, name);
    let weekly = if recent_traffic.is_none() {
        py.None().into_bound(py)
    } else {
        callbacks
            .get_item(1)?
            .call1((field("id")?, field("date_created")?, recent_traffic))?
    };
    let announcement = field("stream_post_policy")?.eq(admins_policy)?;
    let get_setting = callbacks.get_item(2)?;
    let mut settings = Vec::new();
    for name in PREPARED_CHANNEL_GROUP_FIELDS {
        settings.push((
            name,
            get_setting.call1((field(&format!("{name}_id"))?, anonymous_membership))?,
        ));
    }
    // The API's field order differs from the never-subscribed register row;
    // Django still resolves both settings in the same order before rendering.
    let count = settings.len();
    settings.swap(count - 2, count - 1);
    let output = PyDict::new(py);
    for (key, value) in settings {
        output.set_item(key, value)?;
    }
    let creator_id = field("creator_id")?;
    let date = callbacks.get_item(0)?.call1((field("date_created")?,))?;
    append_prepared_channel_fields(
        &output,
        raw,
        creator_id,
        date,
        weekly,
        announcement,
        &callbacks.get_item(3)?,
    )?;
    Ok(Some(output))
}

#[pyfunction]
pub(crate) fn assemble_prepared_spectator_channel_row<'py>(
    py: Python<'py>,
    stream: &Bound<'py, PyAny>,
    anonymous_membership: &Bound<'py, PyAny>,
    admins_policy: &Bound<'py, PyAny>,
    callbacks: &Bound<'py, PyTuple>,
) -> PyResult<Option<Bound<'py, PyDict>>> {
    if callbacks.len() != 7 {
        return Ok(None);
    }
    let values = PyDict::new(py);
    let setting = callbacks.get_item(0)?;
    for field in PREPARED_CHANNEL_GROUP_FIELDS {
        let id = stream.getattr(format!("{field}_id"))?;
        values.set_item(field, setting.call1((id, anonymous_membership))?)?;
    }
    values.set_item("creator_id", stream.getattr("creator_id")?)?;
    let date = callbacks
        .get_item(1)?
        .call1((stream.getattr("date_created")?,))?;
    values.set_item("date_created", date)?;
    for field in [
        "default_push_notifications",
        "description",
        "first_message_id",
        "folder_id",
        "history_public_to_subscribers",
        "invite_only",
    ] {
        values.set_item(field, stream.getattr(field)?)?;
    }
    values.set_item("is_archived", stream.getattr("deactivated")?)?;
    for field in [
        "is_recently_active",
        "is_web_public",
        "message_retention_days",
        "name",
        "rendered_description",
    ] {
        values.set_item(field, stream.getattr(field)?)?;
    }
    values.set_item("stream_id", stream.getattr("id")?)?;
    let policy = callbacks
        .get_item(2)?
        .call1((stream.getattr("can_send_message_group")?,))?;
    let topics_policy = stream.getattr("topics_policy")?;
    values.set_item("is_announcement_only", policy.eq(admins_policy)?)?;
    values.set_item("stream_post_policy", policy)?;
    values.set_item("color", callbacks.get_item(3)?.call0()?)?;
    values.set_item(
        "stream_weekly_traffic",
        callbacks.get_item(4)?.call1((
            stream.getattr("id")?,
            stream.getattr("date_created")?,
            PyDict::new(py),
        ))?,
    )?;

    for field in [
        "audible_notifications",
        "desktop_notifications",
        "email_notifications",
        "in_home_view",
        "push_notifications",
        "wildcard_mentions_notify",
    ] {
        values.set_item(field, true)?;
    }
    values.set_item("is_muted", false)?;
    values.set_item("pin_to_top", false)?;

    let output = PyDict::new(py);
    for field in SUBSCRIPTION_FIELDS {
        match field {
            "is_recently_active" => continue, // Spectator rows have a different key order.
            "icon_url" => {
                output.set_item(
                    field,
                    callbacks
                        .get_item(5)?
                        .call1((stream.getattr("id")?, stream.getattr("icon_key")?))?,
                )?;
            }
            "subscriber_count" => output.set_item(field, stream.getattr(field)?)?,
            "topics_policy" => {
                let policy = callbacks.get_item(6)?.call1((&topics_policy,))?;
                output.set_item(field, policy.getattr("name")?)?;
            }
            _ => {
                output.set_item(field, prepared_channel_field(&values, field)?)?;
                if field == "is_muted" {
                    output.set_item(
                        "is_recently_active",
                        prepared_channel_field(&values, "is_recently_active")?,
                    )?;
                }
            }
        }
    }
    Ok(Some(output))
}

#[pyfunction]
pub(crate) fn assemble_prepared_model_stream_row<'py>(
    py: Python<'py>,
    stream: &Bound<'py, PyAny>,
    recent_traffic: &Bound<'py, PyAny>,
    anonymous_membership: &Bound<'py, PyAny>,
    admins_policy: &Bound<'py, PyAny>,
    callbacks: &Bound<'py, PyTuple>,
) -> PyResult<Option<Bound<'py, PyDict>>> {
    if callbacks.len() != 6 || anonymous_membership.is_none() {
        return Ok(None);
    }
    let weekly = if recent_traffic.is_none() {
        py.None().into_bound(py)
    } else {
        callbacks.get_item(0)?.call1((
            stream.getattr("id")?,
            stream.getattr("date_created")?,
            recent_traffic,
        ))?
    };
    let setting = callbacks.get_item(1)?;
    let output = PyDict::new(py);
    for field in PREPARED_CHANNEL_GROUP_FIELDS {
        let id = stream.getattr(format!("{field}_id"))?;
        output.set_item(field, setting.call1((id, anonymous_membership))?)?;
    }
    let policy = callbacks
        .get_item(2)?
        .call1((stream.getattr("can_send_message_group")?,))?;
    output.set_item("creator_id", stream.getattr("creator_id")?)?;
    let date = callbacks
        .get_item(3)?
        .call1((stream.getattr("date_created")?,))?;
    output.set_item("date_created", date)?;
    for field in [
        "default_push_notifications",
        "description",
        "first_message_id",
        "folder_id",
    ] {
        output.set_item(field, stream.getattr(field)?)?;
    }
    let icon = callbacks
        .get_item(4)?
        .call1((stream.getattr("id")?, stream.getattr("icon_key")?))?;
    output.set_item("icon_url", icon)?;
    for field in ["history_public_to_subscribers", "invite_only"] {
        output.set_item(field, stream.getattr(field)?)?;
    }
    output.set_item("is_announcement_only", policy.eq(admins_policy)?)?;
    output.set_item("is_archived", stream.getattr("deactivated")?)?;
    for field in [
        "is_recently_active",
        "is_web_public",
        "message_retention_days",
        "name",
        "rendered_description",
    ] {
        output.set_item(field, stream.getattr(field)?)?;
    }
    output.set_item("stream_id", stream.getattr("id")?)?;
    output.set_item("stream_post_policy", policy)?;
    output.set_item("stream_weekly_traffic", weekly)?;
    output.set_item("subscriber_count", stream.getattr("subscriber_count")?)?;
    let topic_policy = callbacks
        .get_item(5)?
        .call1((stream.getattr("topics_policy")?,))?;
    output.set_item("topics_policy", topic_policy.getattr("name")?)?;
    Ok(Some(output))
}
