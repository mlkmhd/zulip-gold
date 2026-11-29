//! Select which already-prepared group to display in a notification.

use pyo3::prelude::*;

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
