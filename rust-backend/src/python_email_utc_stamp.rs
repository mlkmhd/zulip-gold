//! Parse canonical UTC timestamps emitted in Zulip's rendered email messages.

use pyo3::prelude::*;
use pyo3::types::PyString;

fn digits(bytes: &[u8]) -> Option<u32> {
    bytes.iter().try_fold(0u32, |value, &byte| {
        byte.is_ascii_digit()
            .then(|| value * 10 + u32::from(byte - b'0'))
    })
}

#[pyfunction]
pub(crate) fn parse_prepared_email_utc_stamp<'py>(
    value: &Bound<'py, PyAny>,
    datetime: &Bound<'py, PyAny>,
) -> Option<Bound<'py, PyAny>> {
    let py = value.py();
    // Older Python versions did not accept Z or all fraction lengths.
    if py.version_info() < (3, 11) {
        return None;
    }
    let text = value
        .cast_exact::<PyString>()
        .ok()?
        .to_str()
        .ok()?
        .as_bytes();
    let core = text
        .strip_suffix(b"Z")
        .or_else(|| text.strip_suffix(b"+00:00"))?;
    if core.len() < 19 || [core[4], core[7], core[10], core[13], core[16]] != *b"--T::" {
        return None;
    }
    let microseconds = if core.len() == 19 {
        0
    } else {
        let fraction = core[19..].strip_prefix(b".")?;
        if !(1..=6).contains(&fraction.len()) {
            return None;
        }
        digits(fraction)? * 10u32.pow(6 - fraction.len() as u32)
    };
    let utc = py
        .import("datetime")
        .ok()?
        .getattr("timezone")
        .ok()?
        .getattr("utc")
        .ok()?;
    // The standard constructor remains responsible for calendar bounds.
    datetime
        .call1((
            digits(&core[..4])?,
            digits(&core[5..7])?,
            digits(&core[8..10])?,
            digits(&core[11..13])?,
            digits(&core[14..16])?,
            digits(&core[17..19])?,
            microseconds,
            utc,
        ))
        .ok()
}
