//! Render validated Intercom admin event notices.

use pyo3::prelude::*;
use pyo3::types::PyString;

#[pyfunction]
pub(crate) fn render_prepared_intercom(
    kind: &str,
    name: &Bound<'_, PyString>,
    detail: &Bound<'_, PyString>,
) -> Option<String> {
    let name = name.to_str().ok()?;
    let detail = detail.to_str().ok()?;
    match kind {
        "role" => Some(format!("{name} is {detail} an admin.")),
        "session" => Some(format!("{name} {detail}.")),
        "available" => Some(format!("{name} is now available.")),
        "away" => {
            let reason = detail.strip_suffix('.').unwrap_or(detail);
            if reason.is_empty() {
                Some(format!("{name} is away."))
            } else {
                Some(format!("{name} is away ({reason})."))
            }
        }
        _ => None,
    }
}
