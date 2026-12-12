//! Prepare Zendesk topics, counting Python Unicode code points.

use pyo3::prelude::*;
use pyo3::types::PyString;

use crate::python_text_bytes::{python_string_bytes, python_string_from_bytes};

#[pyfunction]
pub(crate) fn prepare_zendesk_ticket_topic<'py>(
    id: &Bound<'py, PyString>,
    title: &Bound<'_, PyString>,
) -> Option<Bound<'py, PyString>> {
    const LIMIT: usize = 60;
    const ELLIPSIS: &[u8] = b"...";
    let mut output = b"#".to_vec();
    output.extend_from_slice(&python_string_bytes(id)?);
    output.extend_from_slice(b": ");
    output.extend_from_slice(&python_string_bytes(title)?);

    // In UTF-8 with surrogatepass, each Python code point starts at a
    // non-continuation byte, including standalone surrogate code points.
    let mut code_points = output
        .iter()
        .enumerate()
        .filter_map(|(i, byte)| (byte & 0b1100_0000 != 0b1000_0000).then_some(i));
    if let Some(cutoff) = code_points.nth(LIMIT - ELLIPSIS.len())
        && code_points.nth(ELLIPSIS.len() - 1).is_some()
    {
        output.truncate(cutoff);
        output.extend_from_slice(ELLIPSIS);
    }
    python_string_from_bytes(id.py(), &output)
}
