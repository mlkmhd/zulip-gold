//! Render a validated OpenCollective donation notice.

use pyo3::prelude::*;
use pyo3::types::PyString;

#[pyfunction]
pub(crate) fn render_prepared_opencollective(
    name: &Bound<'_, PyString>,
    amount: &Bound<'_, PyString>,
) -> Option<String> {
    let name = name.to_str().ok()?;
    let amount = amount.to_str().ok()?;
    Some(if name == "Incognito" {
        format!("An **Incognito** member donated **{amount}**! :tada:")
    } else {
        format!("@_**{name}** donated **{amount}**! :tada:")
    })
}
