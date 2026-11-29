use pyo3::prelude::*;
use pyo3::types::{PyDict, PyList, PyString};

#[pyfunction]
pub(crate) fn replace_prepared_rocketchat_mentions(
    content: &Bound<'_, PyAny>,
    replacements: &Bound<'_, PyAny>,
) -> Option<String> {
    let text = content.cast_exact::<PyString>().ok()?.to_str().ok()?;
    let rows = replacements.cast_exact::<PyList>().ok()?;
    let mut text = text
        .replace("@all", "@**all**")
        .replace("@here", "@**all**");
    // Each ordered replacement sees the previous output, including text
    // introduced by an earlier rule.
    for row in rows.iter() {
        let row = row.cast_exact::<PyDict>().ok()?;
        let pattern = row.get_item("rc_mention").ok()??;
        let pattern = pattern.cast_exact::<PyString>().ok()?.to_str().ok()?;
        let replacement = row.get_item("zulip_mention").ok()??;
        let replacement = replacement.cast_exact::<PyString>().ok()?.to_str().ok()?;
        text = text.replace(pattern, replacement);
    }
    Some(text)
}
