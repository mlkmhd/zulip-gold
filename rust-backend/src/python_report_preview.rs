//! Assemble prepared moderation report text, without routing or sending it.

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

#[pyfunction]
pub(crate) fn format_prepared_report_confirmation(
    template: &Bound<'_, PyAny>,
    message_url: &Bound<'_, PyAny>,
    reason: &Bound<'_, PyAny>,
) -> Option<String> {
    let (mut rest, message_url, reason) = (
        exact_text(template)?,
        exact_text(message_url)?,
        exact_text(reason)?,
    );
    let mut result = String::with_capacity(rest.len());
    while let Some(index) = rest.find(['{', '}']) {
        result.push_str(&rest[..index]);
        rest = &rest[index..];
        if let Some(after) = rest.strip_prefix("{{") {
            result.push('{');
            rest = after;
        } else if let Some(after) = rest.strip_prefix("}}") {
            result.push('}');
            rest = after;
        } else if let Some(after) = rest.strip_prefix("{message_url}") {
            result.push_str(message_url);
            rest = after;
        } else if let Some(after) = rest.strip_prefix("{reason}") {
            result.push_str(reason);
            rest = after;
        } else {
            // Let Python implement uncommon format directives and errors.
            return None;
        }
    }
    result.push_str(rest);
    Some(result)
}
