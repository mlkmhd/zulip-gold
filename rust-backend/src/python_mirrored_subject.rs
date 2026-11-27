//! Prepare an email subject after Python has applied its reply-prefix rules.

use pyo3::prelude::*;
use pyo3::types::PyString;

use crate::python_text_bytes::python_string_bytes;

#[pyfunction]
pub(crate) fn prepare_mirrored_subject(
    stripped: &Bound<'_, PyAny>,
    empty_topic_only: bool,
    max_topic_length: usize,
) -> Option<(String, bool, bool)> {
    let input = python_string_bytes(stripped.cast_exact::<PyString>().ok()?)?;
    let mut subject = String::with_capacity(input.len());
    let mut length = 0;

    // Surrogate-pass UTF-8 supplies only lone surrogate encodings in invalid
    // chunks. Those are the Cs characters the Python reference discards.
    for chunk in input.utf8_chunks() {
        for ch in chunk.valid().chars() {
            let codepoint = ch as u32;
            let noncharacter =
                (0xfdd0..=0xfdef).contains(&codepoint) || (codepoint & 0xffff) >= 0xfffe;
            if !ch.is_control() && !noncharacter {
                subject.push(ch);
                length += 1;
            }
        }
    }
    let use_default_topic = subject.is_empty() && !empty_topic_only;
    let include_subject = empty_topic_only || length > max_topic_length;
    Some((subject, use_default_topic, include_subject))
}
