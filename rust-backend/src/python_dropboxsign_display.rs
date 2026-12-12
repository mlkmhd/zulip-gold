//! Render validated Dropbox Sign notification bodies.

use pyo3::prelude::*;
use pyo3::types::PyString;

fn recipients_text(recipients: &[String]) -> Option<String> {
    let (last, first) = recipients.split_last()?;
    if first.is_empty() {
        Some(last.clone())
    } else {
        Some(format!("{}, and {last}", first.join(", ")))
    }
}

#[pyfunction]
pub(crate) fn render_prepared_dropboxsign(
    title: &Bound<'_, PyAny>,
    awaiting: &Bound<'_, PyAny>,
    signed: &Bound<'_, PyAny>,
) -> Option<String> {
    let title = title.cast_exact::<PyString>().ok()?.to_str().ok()?;
    let awaiting = awaiting.extract::<Vec<String>>().ok()?;
    let signed = signed.extract::<Vec<String>>().ok()?;
    let awaiting = recipients_text(&awaiting)
        .map(|recipients| format!("is awaiting the signature of {recipients}"));
    let signed =
        recipients_text(&signed).map(|recipients| format!("was just signed by {recipients}"));
    let actions = match (awaiting, signed) {
        (Some(awaiting), Some(signed)) => format!("{awaiting}, and {signed}"),
        (Some(action), None) | (None, Some(action)) => action,
        (None, None) => String::new(),
    };
    Some(format!("The `{title}` document {actions}."))
}
