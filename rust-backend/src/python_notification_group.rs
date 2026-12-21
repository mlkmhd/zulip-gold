//! Select which already-prepared group to display in a notification.

use pyo3::{
    prelude::*,
    types::{PyBool, PyInt, PyTuple},
};

#[pyfunction]
pub(crate) fn select_prepared_notification_group<'py>(
    candidates: &Bound<'py, PyAny>,
) -> PyResult<Option<Bound<'py, PyAny>>> {
    let mut smallest = None;
    let mut smallest_size = None;
    for candidate in candidates.try_iter()? {
        let candidate = candidate?;
        let size = candidate.getattr("members_count")?.extract::<usize>()?;
        if smallest_size.is_none_or(|previous| size < previous) {
            smallest = Some(candidate);
            smallest_size = Some(size);
        }
    }
    Ok(smallest)
}

#[pyfunction]
pub(crate) fn select_prepared_notification_member_groups<'py>(
    personally_mentioned: &Bound<'py, PyAny>,
    ordered_groups: &Bound<'py, PyAny>,
    get_group_members: &Bound<'py, PyAny>,
) -> PyResult<Bound<'py, pyo3::types::PyDict>> {
    let selected = pyo3::types::PyDict::new(ordered_groups.py());
    for group in ordered_groups.try_iter()? {
        let group = group?;
        let members = get_group_members.call1((&group,))?;
        for member in members.try_iter()? {
            let member = member?;
            if personally_mentioned.contains(&member)? {
                continue;
            }
            if selected.contains(&member)? {
                let previous = selected.as_any().get_item(&member)?;
                let previous_members = get_group_members.call1((previous,))?;
                if previous_members.len()? <= members.len()? {
                    continue;
                }
            }
            selected.set_item(member, &group)?;
        }
    }
    Ok(selected)
}

#[pyfunction]
pub(crate) fn prepare_notification_group_ids<'py>(
    messages: &Bound<'py, pyo3::types::PyList>,
    mention_trigger: &Bound<'py, PyAny>,
) -> PyResult<Option<Vec<Bound<'py, PyAny>>>> {
    let group_key = "mentioned_user_group_id";
    // As in the existing function, personal mentions take precedence before
    // any group IDs are read for deduplication or queried for display.
    for message in messages.iter() {
        if message.call_method1("get", (group_key,))?.is_none()
            && message.get_item("trigger")?.eq(mention_trigger)?
        {
            return Ok(None);
        }
    }
    let mut group_ids = Vec::new();
    for message in messages.iter() {
        if !message.call_method1("get", (group_key,))?.is_none() {
            group_ids.push(message.get_item(group_key)?);
        }
    }
    let ordered = pyo3::types::PyDict::new(messages.py());
    for group in group_ids {
        ordered.set_item(group, messages.py().None())?;
    }
    Ok(Some(ordered.keys().iter().collect()))
}

/// Select the reason in priority order after Python has checked eligibility.
#[pyfunction]
pub(crate) fn select_prepared_notification_trigger<'py>(
    data: &Bound<'py, PyAny>,
    ordered_rules: &Bound<'py, PyTuple>,
) -> PyResult<Option<Bound<'py, PyAny>>> {
    for rule in ordered_rules.iter() {
        let rule = rule.cast::<pyo3::types::PyTuple>()?;
        let attribute = rule.get_item(0)?.cast_into::<pyo3::types::PyString>()?;
        if data.getattr(attribute)?.is_truthy()? {
            return Ok(Some(rule.get_item(1)?));
        }
    }
    Ok(None)
}

type NotificationTriggers<'py> = (Option<Bound<'py, PyAny>>, Option<Bound<'py, PyAny>>);

#[pyfunction]
pub(crate) fn plan_event_notification_triggers<'py>(
    data: &Bound<'py, PyAny>,
    acting_user_id: &Bound<'py, PyAny>,
    idle: &Bound<'py, PyAny>,
    push_rules: &Bound<'py, PyTuple>,
    email_rules: &Bound<'py, PyTuple>,
) -> Option<NotificationTriggers<'py>> {
    let enabled = |field| {
        Some(
            data.getattr(field)
                .ok()?
                .cast_into_exact::<PyBool>()
                .ok()?
                .is_true(),
        )
    };
    let user_id = data
        .getattr("user_id")
        .ok()?
        .cast_into_exact::<PyInt>()
        .ok()?;
    let acting_user_id = acting_user_id.cast_exact::<PyInt>().ok()?;
    let idle = idle.cast_exact::<PyBool>().ok()?.is_true();
    if user_id.as_any().eq(acting_user_id.as_any()).ok()?
        || enabled("sender_is_muted")?
        || enabled("disable_external_notifications")?
    {
        return Some((None, None));
    }

    let push = if idle || enabled("online_push_enabled")? {
        select_prepared_notification_trigger(data, push_rules).ok()?
    } else {
        None
    };
    let email = if idle {
        select_prepared_notification_trigger(data, email_rules).ok()?
    } else {
        None
    };
    Some((push, email))
}
