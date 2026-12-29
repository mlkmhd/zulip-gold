use std::collections::HashSet;

use pyo3::prelude::*;
use pyo3::types::{PyInt, PyList, PySet};

const READ: u16 = 1;
const MENTIONED: u16 = 8;
const PRIVATE: u16 = 2048;

type UserMessages = (Vec<(i64, u16)>, usize);

#[pyfunction]
pub(crate) fn prepare_slack_usermessages(
    subscribers: &Bound<'_, PyAny>,
    mentions: &Bound<'_, PyAny>,
    idle: &Bound<'_, PyAny>,
    private: bool,
) -> PyResult<Option<UserMessages>> {
    let (Ok(subscribers), Ok(mentions), Ok(idle)) = (
        subscribers.cast_exact::<PySet>(),
        mentions.cast_exact::<PyList>(),
        idle.cast_exact::<PySet>(),
    ) else {
        return Ok(None);
    };
    let Some(mentioned): Option<HashSet<i64>> =
        mentions.iter().map(|item| user_id(&item)).collect()
    else {
        return Ok(None);
    };
    let mut rows = Vec::with_capacity(subscribers.len());
    let mut skipped = 0;
    let base_flags = READ | if private { PRIVATE } else { 0 };
    for user in subscribers.iter() {
        let Some(id) = user_id(&user) else {
            return Ok(None);
        };
        let is_mentioned = mentioned.contains(&id);
        if !is_mentioned && !private && idle.contains(&user)? {
            skipped += 1;
        } else {
            rows.push((id, base_flags | if is_mentioned { MENTIONED } else { 0 }));
        }
    }
    rows.sort_unstable_by_key(|(id, _)| *id);
    Ok(Some((rows, skipped)))
}

fn user_id(value: &Bound<'_, PyAny>) -> Option<i64> {
    value.cast_exact::<PyInt>().ok()?.extract().ok()
}
