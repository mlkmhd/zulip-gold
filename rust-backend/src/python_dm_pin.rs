//! Change only a Django-authorized user's existing direct-message subscription.

use pyo3::prelude::*;

use crate::direct_message_group::{PIN_EXISTING_SQL, member_hash};

#[pyfunction]
pub(crate) fn set_existing_dm_pin(
    cursor: &Bound<'_, PyAny>,
    actor: i32,
    member_ids: Vec<i32>,
    pinned: bool,
) -> PyResult<String> {
    cursor.call_method1(
        "execute",
        (
            PIN_EXISTING_SQL,
            (
                member_hash(&member_ids),
                member_ids.len(),
                actor,
                pinned,
                actor,
                pinned,
                pinned,
            ),
        ),
    )?;
    let (result,): (String,) = cursor.call_method0("fetchone")?.extract()?;
    Ok(result)
}
