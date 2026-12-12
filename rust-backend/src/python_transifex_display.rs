//! Render the topic and message for a validated Transifex completion notice.

use pyo3::prelude::*;
use pyo3::types::PyString;

#[pyfunction]
pub(crate) fn render_prepared_transifex(
    project: &Bound<'_, PyString>,
    language: &Bound<'_, PyString>,
    resource: &Bound<'_, PyString>,
    reviewed: bool,
) -> Option<(String, String)> {
    let project = project.to_str().ok()?;
    let language = language.to_str().ok()?;
    let resource = resource.to_str().ok()?;
    let action = if reviewed { "reviewed" } else { "translated" };
    Some((
        format!("{project} in {language}"),
        format!("Resource {resource} fully {action}."),
    ))
}
