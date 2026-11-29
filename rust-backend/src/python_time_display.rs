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

fn validate_components(fields: [u32; 6]) -> Option<[u32; 6]> {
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
    Some(fields)
}

fn format_local_global_time(fields: [u32; 6]) -> Option<String> {
    let [year, month, day, hour, minute, second] = validate_components(fields)?;
    Some(format!(
        "<time:{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}"
    ))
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

fn format_utc_components(fields: [u32; 6]) -> Option<String> {
    let mut text = format_local_global_time(fields)?;
    text.push_str("+00:00>");
    Some(text)
}

#[pyfunction]
pub(crate) fn format_prepared_unix_global_time(seconds: &Bound<'_, PyAny>) -> Option<String> {
    let seconds = seconds.cast_exact::<PyInt>().ok()?.extract::<i64>().ok()?;
    // Python datetime's inclusive bounds, 0001-01-01 through 9999-12-31.
    if !(-62_135_596_800..=253_402_300_799).contains(&seconds) {
        return None;
    }
    let second_of_day = seconds.rem_euclid(86_400);
    // The Gregorian calendar repeats every 400 years. Using March as
    // month zero places leap day at the end of its year.
    let march_based_day = seconds.div_euclid(86_400) + 719_468;
    let era = march_based_day / 146_097;
    let day_of_era = march_based_day % 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = 400 * era + year_of_era + i64::from(month <= 2);
    format_utc_components([
        u32::try_from(year).ok()?,
        u32::try_from(month).ok()?,
        u32::try_from(day).ok()?,
        u32::try_from(second_of_day / 3_600).ok()?,
        u32::try_from(second_of_day / 60 % 60).ok()?,
        u32::try_from(second_of_day % 60).ok()?,
    ])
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
