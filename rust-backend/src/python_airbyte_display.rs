//! Format an Airbyte notification using already validated parts.

use std::fmt::Write as _;

use pyo3::prelude::*;
use pyo3::types::{PyString, PyTuple};

#[pyfunction]
pub(crate) fn render_prepared_airbyte_sync(
    fields: &Bound<'_, PyTuple>,
) -> Option<(String, String)> {
    let [
        workspace,
        connection,
        connection_url,
        source,
        source_url,
        destination,
        destination_url,
        records_emitted,
        records_committed,
        bytes_emitted,
        bytes_committed,
        duration,
        error,
    ] = fields.iter().collect::<Vec<_>>().try_into().ok()?;
    fn text<'a>(value: &'a Bound<'_, PyAny>) -> Option<&'a str> {
        value.cast_exact::<PyString>().ok()?.to_str().ok()
    }
    let workspace = text(&workspace)?;
    let connection = text(&connection)?;
    let connection_url = text(&connection_url)?;
    let source = text(&source)?;
    let source_url = text(&source_url)?;
    let destination = text(&destination)?;
    let destination_url = text(&destination_url)?;
    let records_emitted = text(&records_emitted)?;
    let records_committed = text(&records_committed)?;
    let bytes_emitted = text(&bytes_emitted)?;
    let bytes_committed = text(&bytes_committed)?;
    let duration = text(&duration)?;
    let (emoji, status) = if error.is_none() {
        (":green_circle:", "succeeded")
    } else {
        (":red_circle:", "failed")
    };
    let mut body = format!(
        "{emoji} Airbyte sync **{status}** for [{connection}]({connection_url}).\n\n\n\
         * **Source:** [{source}]({source_url})\n\
         * **Destination:** [{destination}]({destination_url})\n\
         * **Records:** {records_emitted} emitted, {records_committed} committed\n\
         * **Bytes:** {bytes_emitted} emitted, {bytes_committed} committed\n\
         * **Duration:** {duration}\n"
    );
    if !error.is_none() {
        write!(body, "\n**Error message:** {}", text(&error)?).ok()?;
    }
    Some((format!("{workspace} - {connection}"), body))
}
