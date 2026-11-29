use pyo3::prelude::*;
use pyo3::types::PyString;

#[pyfunction]
pub(crate) fn find_prepared_mattermost_mentions(content: &Bound<'_, PyAny>) -> Option<Vec<String>> {
    let text = content.cast_exact::<PyString>().ok()?.to_str().ok()?;
    let bytes = text.as_bytes();
    let mut names = Vec::new();
    let mut cursor = 0;
    while cursor < bytes.len() {
        let at = cursor;
        cursor += 1;
        if bytes[at] != b'@'
            || (at > 0
                && (bytes[at - 1].is_ascii_alphanumeric()
                    || matches!(bytes[at - 1], b'-' | b'_' | b'.')))
        {
            continue;
        }
        let start = cursor;
        // Only ASCII can be consumed after the at-sign, so both ends of
        // the resulting slice are UTF-8 character boundaries.
        while bytes.get(cursor).is_some_and(u8::is_ascii_alphanumeric) {
            cursor += 1;
            if matches!(bytes.get(cursor), Some(b'_' | b'.')) {
                cursor += 1;
            }
        }
        if cursor != start {
            names.push(text[start..cursor].to_owned());
        }
    }
    Some(names)
}

#[pyfunction]
pub(crate) fn replace_prepared_mattermost_workspace_mentions(
    content: &Bound<'_, PyAny>,
) -> Option<String> {
    let text = content.cast_exact::<PyString>().ok()?.to_str().ok()?;
    Some(
        text.replace("@channel", "@**all**")
            .replace("@all", "@**all**")
            .replace("@here", "@**all**"),
    )
}
