//! Assemble a prepared moderation report preview, without routing or sending it.

use pyo3::prelude::*;
use pyo3::types::PyString;

fn exact_text<'a>(value: &'a Bound<'_, PyAny>) -> Option<&'a str> {
    value.cast_exact::<PyString>().ok()?.to_str().ok()
}

#[pyfunction]
pub(crate) fn format_prepared_report_preview(
    reason: &Bound<'_, PyAny>,
    description: &Bound<'_, PyAny>,
    original_message: &Bound<'_, PyAny>,
    message: &Bound<'_, PyAny>,
    fence: &Bound<'_, PyAny>,
) -> Option<String> {
    let (reason, description, original_message, message, fence) = (
        exact_text(reason)?,
        exact_text(description)?,
        exact_text(original_message)?,
        exact_text(message)?,
        exact_text(fence)?,
    );
    Some(format!(
        "\n```quote\n**{reason}**. {description}\n```\n\n\
         {fence} spoiler {original_message}\n{message}\n{fence}\n"
    ))
}
