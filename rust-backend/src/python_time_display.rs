//! Fixed display strings over components already prepared by Python.

use std::fmt::Write;

use crate::python_text_bytes::{python_string_bytes, python_string_from_bytes};
use pyo3::prelude::*;
use pyo3::types::{PyInt, PyString, PyTuple};

#[pyfunction]
pub(crate) fn wrap_global_time_display<'py>(
    text: &Bound<'py, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let text = text.cast_exact::<PyString>().ok()?;
    let bytes = python_string_bytes(text)?;
    let mut output = Vec::with_capacity(bytes.len().checked_add(7)?);
    output.extend_from_slice(b"<time:");
    output.extend_from_slice(&bytes);
    output.push(b'>');
    python_string_from_bytes(text.py(), &output)
}

#[pyfunction]
pub(crate) fn format_gmt_display_name(
    sign: &Bound<'_, PyAny>,
    hours: &Bound<'_, PyAny>,
    minutes: &Bound<'_, PyAny>,
) -> Option<String> {
    let sign = sign.cast_exact::<PyString>().ok()?.to_str().ok()?;
    let hours = hours.cast_exact::<PyInt>().ok()?.extract::<i64>().ok()?;
    let minutes = minutes.cast_exact::<PyInt>().ok()?.extract::<i64>().ok()?;
    if !matches!(sign, "+" | "-") || !(0..24).contains(&hours) || !(0..60).contains(&minutes) {
        return None;
    }
    Some(format!("GMT{sign}{hours:02}:{minutes:02}"))
}

fn format_local_global_time(components: &Bound<'_, PyAny>) -> Option<String> {
    let components = components.cast_exact::<PyTuple>().ok()?;
    let mut fields = [0_u32; 6];
    if components.len() != fields.len() {
        return None;
    }
    for (field, value) in fields.iter_mut().zip(components.iter()) {
        *field = value.cast_exact::<PyInt>().ok()?.extract().ok()?;
    }
    let [year, month, day, hour, minute, second] = fields;
    if !(1..=9999).contains(&year) {
        return None;
    }
    let leap_year =
        year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if leap_year {
                29
            } else {
                28
            }
        }
        _ => return None,
    };
    if !(1..=days).contains(&day) || hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    Some(format!(
        "<time:{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}"
    ))
}

#[pyfunction]
pub(crate) fn format_prepared_utc_global_time(components: &Bound<'_, PyAny>) -> Option<String> {
    let mut text = format_local_global_time(components)?;
    text.push_str("+00:00>");
    Some(text)
}

#[pyfunction]
pub(crate) fn format_prepared_fixed_offset_global_time(
    components: &Bound<'_, PyAny>,
    offset: &Bound<'_, PyAny>,
) -> Option<String> {
    let offset = offset.cast_exact::<PyInt>().ok()?.extract::<i64>().ok()?;
    let absolute = offset.unsigned_abs();
    if absolute >= 86_400_000_000 {
        return None;
    }
    let mut text = format_local_global_time(components)?;
    let sign = if offset < 0 { '-' } else { '+' };
    let seconds = absolute / 1_000_000;
    let hours = seconds / 3600;
    let minutes = seconds / 60 % 60;
    let whole_seconds = seconds % 60;
    let micros = absolute % 1_000_000;
    write!(text, "{sign}{hours:02}:{minutes:02}").ok()?;
    if whole_seconds != 0 || micros != 0 {
        write!(text, ":{whole_seconds:02}").ok()?;
        if micros != 0 {
            write!(text, ".{micros:06}").ok()?;
        }
    }
    text.push('>');
    Some(text)
}

#[pyfunction]
pub(crate) fn format_prepared_icu_gmt_offset(offset: &Bound<'_, PyAny>) -> Option<String> {
    let seconds = offset.cast_exact::<PyInt>().ok()?.extract::<i64>().ok()?;
    let unsigned = seconds.unsigned_abs();
    if unsigned >= 86_400 || !unsigned.is_multiple_of(60) {
        return None;
    }
    let hours = unsigned / 3600;
    let minutes = unsigned / 60 % 60;
    let sign = if seconds < 0 { '-' } else { '+' };
    Some(format!("GMT{sign}{hours:02}:{minutes:02}"))
}
