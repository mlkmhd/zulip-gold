//! Render the existing Grafana 7 notification after Django has parsed it.

use std::fmt::Write as _;

use pyo3::prelude::*;
use pyo3::types::{PyList, PyString, PyTuple};

use crate::draft_text::is_python_whitespace;

#[pyfunction]
pub(crate) fn render_prepared_grafana_legacy(
    fields: &Bound<'_, PyTuple>,
    matches: &Bound<'_, PyList>,
) -> Option<String> {
    fn text<'a>(value: &'a Bound<'_, PyAny>) -> Option<&'a str> {
        value.cast_exact::<PyString>().ok()?.to_str().ok()
    }

    let [state, rule, url, message, image] = fields.iter().collect::<Vec<_>>().try_into().ok()?;
    let state = text(&state)?;
    let icon = match state {
        "alerting" => ":alert:",
        "ok" => ":squared_ok:",
        "no_data" | "paused" | "pending" | "unknown" => ":info:",
        _ => return None,
    };
    let rule = text(&rule)?;
    let url = text(&url)?;
    let mut body = format!(
        "{icon} **{}**\n\n[{rule}]({url})\n\n",
        state.to_ascii_uppercase()
    );
    if !message.is_none() {
        write!(body, "{}\n\n", text(&message)?).ok()?;
    }
    for value in matches.iter() {
        let row = value.cast_exact::<PyTuple>().ok()?;
        if row.len() != 2 {
            return None;
        }
        let metric = row.get_item(0).ok()?;
        let measured = row.get_item(1).ok()?;
        writeln!(body, "**{}:** {}", text(&metric)?, text(&measured)?).ok()?;
    }
    if !image.is_none() {
        write!(body, "\n[Click to view visualization]({})", text(&image)?).ok()?;
    }
    let trimmed = body.trim_matches(is_python_whitespace);
    Some(trimmed.to_owned())
}
