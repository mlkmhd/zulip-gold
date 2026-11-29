use pyo3::prelude::*;
use pyo3::types::{PyList, PyString};

#[pyfunction]
pub(crate) fn join_prepared_import_attachment_text(
    parts: &Bound<'_, PyAny>,
    separator: &Bound<'_, PyAny>,
) -> Option<String> {
    let parts = parts.cast_exact::<PyList>().ok()?;
    let separator = separator.cast_exact::<PyString>().ok()?.to_str().ok()?;
    let mut output = String::new();
    for (index, part) in parts.iter().enumerate() {
        let part = part.cast_exact::<PyString>().ok()?.to_str().ok()?;
        if index != 0 {
            output.push_str(separator);
        }
        output.push_str(part);
    }
    Some(output)
}

#[pyfunction]
pub(crate) fn append_prepared_import_attachment_text(
    body: &Bound<'_, PyAny>,
    attachment: &Bound<'_, PyAny>,
    separator: &Bound<'_, PyAny>,
) -> Option<String> {
    let body = body.cast_exact::<PyString>().ok()?.to_str().ok()?;
    let attachment = attachment.cast_exact::<PyString>().ok()?.to_str().ok()?;
    let separator = separator.cast_exact::<PyString>().ok()?.to_str().ok()?;
    if body.is_empty() {
        return Some(attachment.to_owned());
    }
    if attachment.is_empty() {
        return Some(body.to_owned());
    }
    let mut text = String::with_capacity(body.len() + separator.len() + attachment.len());
    text.push_str(body);
    text.push_str(separator);
    text.push_str(attachment);
    Some(text)
}
