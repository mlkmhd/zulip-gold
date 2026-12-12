//! Compose prepared Librato violation text without changing payload handling.

use pyo3::prelude::*;
use pyo3::types::PyString;

use crate::python_text_bytes::{python_string_bytes, python_string_from_bytes};

#[pyfunction]
pub(crate) fn render_prepared_librato_violation_header<'py>(
    alert_url: &Bound<'py, PyString>,
    runbook: Option<&Bound<'_, PyString>>,
) -> Option<Bound<'py, PyString>> {
    let mut output = b"Alert [alert_name](".to_vec();
    output.extend_from_slice(&python_string_bytes(alert_url)?);
    output.extend_from_slice(b") has triggered! ");
    if let Some(runbook) = runbook {
        output.extend_from_slice(b"[Reaction steps](");
        output.extend_from_slice(&python_string_bytes(runbook)?);
        output.extend_from_slice(b"):");
    }
    python_string_from_bytes(alert_url.py(), &output)
}

#[pyfunction]
pub(crate) fn render_prepared_librato_violation_row<'py>(
    metric: &Bound<'py, PyString>,
    summary: &Bound<'_, PyString>,
    condition: &Bound<'_, PyString>,
    threshold: &Bound<'_, PyString>,
    recorded: &Bound<'_, PyString>,
    duration: Option<&Bound<'_, PyString>>,
) -> Option<Bound<'py, PyString>> {
    let mut output = b"\n * Metric `".to_vec();
    output.extend_from_slice(&python_string_bytes(metric)?);
    output.extend_from_slice(b"`, ");
    output.extend_from_slice(&python_string_bytes(summary)?);
    output.extend_from_slice(b" was ");
    output.extend_from_slice(&python_string_bytes(condition)?);
    output.push(b' ');
    output.extend_from_slice(&python_string_bytes(threshold)?);
    if let Some(duration) = duration {
        output.extend_from_slice(b" by ");
        output.extend_from_slice(&python_string_bytes(duration)?);
        output.push(b's');
    }
    output.extend_from_slice(b", recorded at ");
    output.extend_from_slice(&python_string_bytes(recorded)?);
    output.push(b'.');
    python_string_from_bytes(metric.py(), &output)
}
