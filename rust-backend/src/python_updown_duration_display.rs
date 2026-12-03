//! Display-only duration wording from already provided integer seconds.

use std::fmt::Write;

use pyo3::prelude::*;
use pyo3::types::{PyInt, PyString};

#[pyfunction]
pub(crate) fn format_updown_duration_display(duration: &Bound<'_, PyAny>) -> Option<String> {
    let duration = duration.cast_exact::<PyInt>().ok()?.extract::<i64>().ok()?;
    let days = duration.div_euclid(86_400);
    let remainder = duration.rem_euclid(86_400);
    let hours = remainder / 3_600;
    let minutes = remainder % 3_600 / 60;
    let seconds = remainder % 60;

    let mut display = String::new();
    for (amount, unit) in [
        (days, "day"),
        (hours, "hour"),
        (minutes, "minute"),
        (seconds, "second"),
    ] {
        if amount > 0 {
            if !display.is_empty() {
                display.push(' ');
            }
            let suffix = if amount == 1 { "" } else { "s" };
            write!(&mut display, "{amount} {unit}{suffix}").ok()?;
        }
    }
    Some(display)
}

#[pyfunction]
pub(crate) fn render_prepared_updown_recovery(
    recovered: bool,
    string_date: &Bound<'_, PyAny>,
) -> Option<String> {
    let string_date = string_date.cast_exact::<PyString>().ok()?.to_str().ok()?;
    Some(match (recovered, string_date) {
        (false, _) => "Service is \x60up\x60.".to_owned(),
        (true, "") => "Service is \x60up\x60 again.".to_owned(),
        (true, duration) => format!("Service is \x60up\x60 again after {duration}."),
    })
}

#[pyfunction]
pub(crate) fn render_prepared_updown_outage(
    error: &Bound<'_, PyAny>,
    pretty_started_at: &Bound<'_, PyAny>,
) -> Option<String> {
    let error = if error.is_none() {
        "None"
    } else {
        error.cast_exact::<PyString>().ok()?.to_str().ok()?
    };
    let pretty_started_at = pretty_started_at
        .cast_exact::<PyString>()
        .ok()?
        .to_str()
        .ok()?;
    Some(format!(
        "Service is \x60down\x60. It returned a {error} error at {pretty_started_at}."
    ))
}
