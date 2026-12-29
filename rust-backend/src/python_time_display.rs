//! Fixed display strings over components already prepared by Python.

use std::fmt::Write;

use crate::python_text_bytes::{python_string_bytes, python_string_from_bytes};
use pyo3::prelude::*;

use crate::global_time::{
    format_local_global_time, format_unix_global_time, format_utc_components, validate_components,
};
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

fn extract_components(components: &Bound<'_, PyAny>) -> Option<[u32; 6]> {
    let components = components.cast_exact::<PyTuple>().ok()?;
    let mut fields = [0_u32; 6];
    if components.len() != fields.len() {
        return None;
    }
    for (field, value) in fields.iter_mut().zip(components.iter()) {
        *field = value.cast_exact::<PyInt>().ok()?.extract().ok()?;
    }
    Some(fields)
}

#[pyfunction]
pub(crate) fn format_prepared_slack_missing_parent_topic(
    components: &Bound<'_, PyAny>,
) -> Option<String> {
    let [year, month, day, hour, minute, second] =
        validate_components(extract_components(components)?)?;
    // strftime's %Y width for years before 1000 depends on the platform.
    if year < 1000 {
        return None;
    }
    Some(format!(
        "{year:04}/{month:02}/{day:02} {hour:02}:{minute:02}:{second:02} No channel message"
    ))
}

#[pyfunction]
pub(crate) fn format_prepared_utc_global_time(components: &Bound<'_, PyAny>) -> Option<String> {
    format_utc_components(extract_components(components)?)
}

#[pyfunction]
pub(crate) fn format_prepared_unix_global_time(seconds: &Bound<'_, PyAny>) -> Option<String> {
    let seconds = seconds.cast_exact::<PyInt>().ok()?.extract::<i64>().ok()?;
    format_unix_global_time(seconds)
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
    let mut text = format_local_global_time(extract_components(components)?)?;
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

fn parse_teams_utc_timestamp(text: &str) -> Option<f64> {
    let value = text
        .strip_suffix('Z')
        .or_else(|| text.strip_suffix("+00:00"))?
        .as_bytes();
    if value.len() < 19 || [value[4], value[7], value[10], value[13], value[16]] != *b"--T::" {
        return None;
    }
    let number = |digits: &[u8]| {
        digits.iter().try_fold(0_u32, |acc, digit| {
            digit
                .is_ascii_digit()
                .then(|| acc * 10 + u32::from(*digit - b'0'))
        })
    };
    let fields = [
        number(&value[0..4])?,
        number(&value[5..7])?,
        number(&value[8..10])?,
        number(&value[11..13])?,
        number(&value[14..16])?,
        number(&value[17..19])?,
    ];
    let micros = if value.len() == 19 {
        0
    } else if (21..=26).contains(&value.len()) && value[19] == b'.' {
        number(&value[20..])? * 10_u32.pow((26 - value.len()) as u32)
    } else {
        return None;
    };
    utc_epoch_from_components(fields, micros)
}

fn utc_epoch_from_components(fields: [u32; 6], micros: u32) -> Option<f64> {
    let [year, month, day, hour, minute, second] = validate_components(fields)?;
    // Keep total microseconds exactly representable before the f64 division.
    if !(1800..=2200).contains(&year) || micros > 999_999 {
        return None;
    }
    let ordinal = |year: u32| {
        let y = i64::from(year) - 1;
        365 * y + y / 4 - y / 100 + y / 400
    };
    let day_offsets = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];
    let leap = month > 2
        && year.is_multiple_of(4)
        && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    let days = ordinal(year) - ordinal(1970) + day_offsets[month as usize - 1] + i64::from(day) - 1
        + i64::from(leap);
    let seconds = days * 86_400 + i64::from(hour * 3600 + minute * 60 + second);
    let total_micros = seconds * 1_000_000 + i64::from(micros);
    Some(total_micros as f64 / 1_000_000.0)
}

#[pyfunction]
pub(crate) fn parse_prepared_teams_utc_timestamp(value: &Bound<'_, PyAny>) -> Option<f64> {
    parse_teams_utc_timestamp(value.cast_exact::<PyString>().ok()?.to_str().ok()?)
}

#[pyfunction]
pub(crate) fn mattermost_epoch_millis_to_seconds(value: &Bound<'_, PyAny>) -> Option<i64> {
    let millis = value.cast_exact::<PyInt>().ok()?.extract::<i64>().ok()?;
    const EXACT_INTEGER_LIMIT: i64 = 1_i64 << 53;
    if !(-EXACT_INTEGER_LIMIT..=EXACT_INTEGER_LIMIT).contains(&millis) {
        return None;
    }
    // Match CPython's true division first, including rounding at large values,
    // and truncate toward zero only after the division.
    Some((millis as f64 / 1000.0).trunc() as i64)
}

#[pyfunction]
pub(crate) fn epoch_seconds_from_prepared_utc(
    fields: &Bound<'_, PyAny>,
    micros: &Bound<'_, PyAny>,
) -> Option<f64> {
    let micros = micros.cast_exact::<PyInt>().ok()?.extract::<u32>().ok()?;
    utc_epoch_from_components(extract_components(fields)?, micros)
}

#[pyfunction]
pub(crate) fn parse_slack_export_timestamp(value: &Bound<'_, PyAny>) -> Option<f64> {
    let raw = value.cast_exact::<PyString>().ok()?.to_str().ok()?;
    let (seconds, micros) = raw.split_once('.')?;
    if seconds.is_empty()
        || seconds.len() > 12
        || micros.len() != 6
        || !seconds
            .bytes()
            .chain(micros.bytes())
            .all(|digit| digit.is_ascii_digit())
    {
        return None;
    }
    raw.parse().ok()
}
