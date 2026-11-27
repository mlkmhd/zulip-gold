//! Image source components from prepared email emoji spans.

use pyo3::prelude::*;
use pyo3::types::PyString;

use crate::python_text_bytes::{is_python_space, python_string_bytes, python_string_from_bytes};

#[pyfunction]
pub(crate) fn extract_email_emoji_code<'py>(
    classes: &Bound<'py, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let classes = classes.cast_exact::<PyString>().ok()?;
    let input = python_string_bytes(classes)?;
    let prefix = b"emoji-";
    for (i, _) in input
        .windows(prefix.len())
        .enumerate()
        .filter(|&(_, candidate)| candidate == prefix)
    {
        let tail = &input[i + prefix.len()..];
        let mut offset = 0;
        let mut end = tail.len();
        for chunk in tail.utf8_chunks() {
            if let Some((position, _)) = chunk
                .valid()
                .char_indices()
                .find(|&(_, c)| is_python_space(c))
            {
                end = offset + position;
                break;
            }
            // A lone surrogate is not whitespace in Python's regular expression.
            offset += chunk.valid().len() + chunk.invalid().len();
        }
        if end != 0 {
            return python_string_from_bytes(classes.py(), &tail[..end]);
        }
    }
    None
}

#[pyfunction]
pub(crate) fn format_email_emoji_source<'py>(
    static_url: &Bound<'py, PyAny>,
    emojiset: &Bound<'py, PyAny>,
    emoji_code: &Bound<'py, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let base = python_string_bytes(static_url.cast_exact::<PyString>().ok()?)?;
    let set = python_string_bytes(emojiset.cast_exact::<PyString>().ok()?)?;
    let code = python_string_bytes(emoji_code.cast_exact::<PyString>().ok()?)?;
    let bytes = [
        base.as_ref(),
        b"generated/emoji/images-",
        set.as_ref(),
        b"-64/",
        code.as_ref(),
        b".png",
    ]
    .concat();
    python_string_from_bytes(static_url.py(), &bytes)
}
