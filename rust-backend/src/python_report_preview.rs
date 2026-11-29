//! Assemble prepared reports and delivery notices, without sending them.

use pyo3::prelude::*;
use pyo3::types::{PyDict, PyString};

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

fn format_literal_fields(
    mut rest: &str,
    mut write_field: impl FnMut(&str, &mut String) -> Option<()>,
) -> Option<String> {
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
        } else {
            let (field, after) = rest.strip_prefix('{')?.split_once('}')?;
            if field.is_empty()
                || !field
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'_')
                || field.as_bytes()[0].is_ascii_digit()
            {
                // Python owns attribute/index access, format directives and errors.
                return None;
            }
            write_field(field, &mut result)?;
            rest = after;
        }
    }
    result.push_str(rest);
    Some(result)
}

#[pyfunction]
pub(crate) fn format_prepared_report_confirmation(
    template: &Bound<'_, PyAny>,
    message_url: &Bound<'_, PyAny>,
    reason: &Bound<'_, PyAny>,
) -> Option<String> {
    let (template, message_url, reason) = (
        exact_text(template)?,
        exact_text(message_url)?,
        exact_text(reason)?,
    );
    format_literal_fields(template, |name, result| {
        result.push_str(match name {
            "message_url" => message_url,
            "reason" => reason,
            _ => return None,
        });
        Some(())
    })
}

#[pyfunction]
pub(crate) fn format_prepared_report_heading(
    template: &Bound<'_, PyAny>,
    fields: &Bound<'_, PyAny>,
) -> Option<String> {
    let template = exact_text(template)?;
    let fields = fields.cast_exact::<PyDict>().ok()?;
    // Establish the plain-string boundary before reading values; Python
    // otherwise owns formatting of custom objects and special Unicode.
    for (key, value) in fields.iter() {
        exact_text(&key)?;
        exact_text(&value)?;
    }
    format_literal_fields(template, |name, result| {
        let value = fields.get_item(name).ok()??;
        result.push_str(exact_text(&value)?);
        Some(())
    })
}

#[pyfunction]
pub(crate) fn format_prepared_scheduled_failure_text(
    lead: &Bound<'_, PyAny>,
    link: &Bound<'_, PyAny>,
    delivery: &Bound<'_, PyAny>,
    error: &Bound<'_, PyAny>,
) -> Option<String> {
    let (lead, link, delivery, error) = (
        exact_text(lead)?,
        exact_text(link)?,
        exact_text(delivery)?,
        exact_text(error)?,
    );
    let template = format!("{lead}\n\n> {{error_message}}\n\n{link}\n\n");
    format_literal_fields(&template, |name, result| {
        result.push_str(match name {
            "delivery_datetime" => delivery,
            "error_message" => error,
            _ => return None,
        });
        Some(())
    })
}
