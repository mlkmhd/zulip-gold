//! Render prepared OpenProject notices using Python-compatible strings.

use pyo3::prelude::*;
use pyo3::types::{PyDict, PyString};

use crate::python_text_bytes::{python_string_bytes, python_string_from_bytes};

#[pyfunction]
pub(crate) fn render_prepared_openproject_notice<'py>(
    variant: &str,
    fields: &Bound<'py, PyDict>,
) -> Option<Bound<'py, PyString>> {
    let (keys, parts): (&[&str], &[&[u8]]) = match variant {
        "project" => (
            &["name", "action", "parent_project_message"],
            &[b"Project **", b"** was ", b"", b"."],
        ),
        "work_package" => (
            &["subject", "type", "action", "author"],
            &[
                b"**",
                b"** (work package **",
                b"**) was ",
                b" by **",
                b"**.",
            ],
        ),
        "attachment" => (
            &["author", "filename", "container_name"],
            &[b"**", b"** uploaded **", b"** in **", b"**."],
        ),
        "time_entry" => (
            &["user", "duration_message", "parent_message"],
            &[b"**", b"** logged ", b"", b"."],
        ),
        _ => return None,
    };
    let mut output = parts[0].to_vec();
    for (key, part) in keys.iter().zip(&parts[1..]) {
        let value = fields.get_item(key).ok()??;
        output.extend_from_slice(&python_string_bytes(value.cast::<PyString>().ok()?)?);
        output.extend_from_slice(part);
    }
    python_string_from_bytes(fields.py(), &output)
}
