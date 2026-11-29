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
