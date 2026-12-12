//! Render validated Patreon membership and pledge notices.

use pyo3::prelude::*;
use pyo3::types::PyString;

#[pyfunction]
pub(crate) fn render_prepared_patreon(
    event: &str,
    name: &Bound<'_, PyString>,
    amount_or_status: &Bound<'_, PyString>,
    interval: &Bound<'_, PyString>,
    count: &Bound<'_, PyString>,
) -> Option<String> {
    let name = name.to_str().ok()?;
    let amount_or_status = amount_or_status.to_str().ok()?;
    let interval = interval.to_str().ok()?;
    let count = count.to_str().ok()?;
    match event {
        "members:create" => Some(format!("{name} has joined as a member!")),
        "members:update" => Some(format!(
            "{name}'s membership has been updated to {amount_or_status}."
        )),
        "members:delete" => Some(format!("{name}'s membership has ended.")),
        "members:pledge:create" => Some(format!(
            "{name} has pledged ${amount_or_status} per {interval}. :tada:\nTotal number of patrons: {count}"
        )),
        "members:pledge:update" => Some(format!(
            "{name} has updated their pledge to ${amount_or_status} per {interval}. :gear:"
        )),
        "members:pledge:delete" => Some(format!(
            "{name}'s pledge has been cancelled. :cross_mark:\nTotal number of patrons: {count}"
        )),
        _ => None,
    }
}
