//! Assemble an email message after its header and attachment links are prepared.

use pyo3::prelude::*;
use pyo3::types::{PyInt, PyString};

use crate::python_text_bytes::{python_string_bytes, python_string_from_bytes, trim_python_text};

fn starts_codepoint(byte: u8) -> bool {
    byte & 0xc0 != 0x80
}

fn codepoint_count(value: &[u8]) -> i128 {
    value.iter().filter(|&&byte| starts_codepoint(byte)).count() as i128
}

#[pyfunction]
pub(crate) fn assemble_prepared_mirrored_email<'py>(
    preamble: &Bound<'py, PyAny>,
    body: &Bound<'py, PyAny>,
    postamble: &Bound<'py, PyAny>,
    max_length: &Bound<'py, PyAny>,
    notice: &Bound<'py, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let py = body.py();
    let (preamble, body, postamble, notice) = (
        python_string_bytes(preamble.cast_exact::<PyString>().ok()?)?,
        python_string_bytes(body.cast_exact::<PyString>().ok()?)?,
        python_string_bytes(postamble.cast_exact::<PyString>().ok()?)?,
        python_string_bytes(notice.cast_exact::<PyString>().ok()?)?,
    );
    let max_length = i128::from(
        max_length
            .cast_exact::<PyInt>()
            .ok()?
            .extract::<i64>()
            .ok()?,
    );
    let body_budget = max_length - codepoint_count(&preamble) - codepoint_count(&postamble);
    let body_len = codepoint_count(&body);
    let truncated = body_len > body_budget;
    let end = if truncated {
        let stop = body_budget - codepoint_count(&notice);
        // Match Python [:stop], including a negative bound for long attachments.
        let normalized = if stop < 0 { body_len + stop } else { stop };
        let limit = usize::try_from(normalized.clamp(0, body_len)).ok()?;
        body.iter()
            .enumerate()
            .filter(|&(_, &byte)| starts_codepoint(byte))
            .nth(limit)
            .map_or(body.len(), |(offset, _)| offset)
    } else {
        body.len()
    };
    let suffix = if truncated { notice.as_ref() } else { b"" };
    let result = [preamble.as_ref(), &body[..end], suffix, postamble.as_ref()].concat();
    python_string_from_bytes(py, &result)
}

#[pyfunction]
pub(crate) fn finish_prepared_mirrored_body<'py>(
    body: &Bound<'py, PyAny>,
    empty_body: &Bound<'py, PyString>,
) -> Option<Bound<'py, PyString>> {
    let body = body.cast_exact::<PyString>().ok()?;
    let bytes = python_string_bytes(body)?;
    if trim_python_text(&bytes).is_empty() {
        return Some(empty_body.clone());
    }
    if bytes.ends_with(b"\n") {
        return Some(body.clone());
    }
    let mut output = bytes.into_owned();
    output.push(b'\n');
    python_string_from_bytes(body.py(), &output)
}

#[pyfunction]
#[pyo3(signature = (sender, subject))]
pub(crate) fn format_prepared_mirrored_headers<'py>(
    py: Python<'py>,
    sender: Option<&Bound<'py, PyAny>>,
    subject: Option<&Bound<'py, PyAny>>,
) -> Option<Bound<'py, PyString>> {
    let mut output = Vec::new();
    for (label, value) in [
        (b"**From:** ".as_slice(), sender),
        (b"**Subject:** ", subject),
    ] {
        if let Some(value) = value {
            output.extend_from_slice(label);
            output.extend_from_slice(&python_string_bytes(value.cast_exact::<PyString>().ok()?)?);
            output.push(b'\n');
        }
    }
    if !output.is_empty() {
        output.push(b'\n');
    }
    python_string_from_bytes(py, &output)
}
