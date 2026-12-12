//! Render validated Greenhouse application notification bodies.

use pyo3::prelude::*;
use pyo3::types::PyString;

#[pyfunction]
pub(crate) fn render_prepared_greenhouse(
    action: &Bound<'_, PyString>,
    first_name: &Bound<'_, PyString>,
    last_name: &Bound<'_, PyString>,
    candidate_id: &Bound<'_, PyString>,
    role: &Bound<'_, PyString>,
    emails: &Bound<'_, PyString>,
    attachments: &Bound<'_, PyString>,
) -> Option<String> {
    let action = action.to_str().ok()?;
    let first_name = first_name.to_str().ok()?;
    let last_name = last_name.to_str().ok()?;
    let candidate_id = candidate_id.to_str().ok()?;
    let role = role.to_str().ok()?;
    let emails = emails.to_str().ok()?;
    let attachments = attachments.to_str().ok()?;
    Some(format!(
        "{action} {first_name} {last_name} (ID: {candidate_id}), applying for:\n\
         * **Role**: {role}\n\
         * **Emails**: {emails}\n\
         * **Attachments**: {attachments}"
    ))
}
