//! Render a validated Wekan notification without changing Django request handling.

use pyo3::prelude::*;
use pyo3::types::PyString;

#[pyfunction]
pub(crate) fn render_prepared_wekan(value: &Bound<'_, PyAny>) -> Option<String> {
    let text = value.cast_exact::<PyString>().ok()?.to_str().ok()?;
    let url = text.rsplit_once('\n').map_or(text, |(_, url)| url);
    let body = text.replace(url, "").replace('\n', "");
    Some(format!("{body}.\n\n[See in Wekan]({url})"))
}
