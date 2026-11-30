use pyo3::prelude::*;
use pyo3::types::{PyBool, PyDict, PyInt, PyList, PyString, PyTuple};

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

const NEVER_SUB_PERMISSIONS: [&str; 11] = [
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
    for setting in NEVER_SUB_PERMISSIONS {
        if !raw.contains(format!("{setting}_id"))? {
            return Ok(None);
        }
    }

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
    for name in NEVER_SUB_PERMISSIONS {
        output.set_item(
            name,
            setting.call1((field(&format!("{name}_id"))?, anonymous_membership))?,
        )?;
    }
    let policy = field("stream_post_policy")?;
    let announcement = policy.eq(admins_policy)?;
    output.set_item("creator_id", field("creator_id")?)?;
    output.set_item("date_created", date_created)?;
    for key in [
        "default_push_notifications",
        "description",
        "first_message_id",
        "folder_id",
    ] {
        output.set_item(key, field(key)?)?;
    }
    output.set_item(
        "icon_url",
        callbacks
            .get_item(3)?
            .call1((&stream_id, field("icon_key")?))?,
    )?;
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
    output.set_item("stream_id", stream_id)?;
    output.set_item("stream_post_policy", policy)?;
    output.set_item("stream_weekly_traffic", weekly)?;
    output.set_item("subscriber_count", field("subscriber_count")?)?;
    output.set_item("topics_policy", field("topics_policy")?)?;
    Ok(Some(output))
}
