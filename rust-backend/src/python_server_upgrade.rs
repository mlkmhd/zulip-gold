use pyo3::prelude::*;
use pyo3::types::{PyDateAccess, PyDateTime, PyInt, PyTimeAccess, PyTzInfoAccess};

const DAY: i64 = 86_400_000_000;
const LAST_DATETIME: i64 = 3_652_059 * DAY - 1;

fn utc_microseconds(value: &Bound<'_, PyAny>, utc: &Bound<'_, PyAny>) -> Option<i64> {
    let date = value.cast_exact::<PyDateTime>().ok()?;
    if !date.get_tzinfo().is_some_and(|zone| zone.is(utc)) {
        return None;
    }
    const MONTH_OFFSETS: [i64; 12] = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];
    let year = i64::from(date.get_year());
    let previous_year = year - 1;
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let month = date.get_month();
    let day = (365 * previous_year) + (previous_year / 4) - (previous_year / 100)
        + (previous_year / 400)
        + MONTH_OFFSETS[usize::from(month - 1)]
        + i64::from(leap && month > 2)
        + i64::from(date.get_day() - 1);
    let seconds = i64::from(date.get_hour()) * 3600
        + i64::from(date.get_minute()) * 60
        + i64::from(date.get_second());
    Some(day * DAY + seconds * 1_000_000 + i64::from(date.get_microsecond()))
}

#[pyfunction]
pub(crate) fn prepared_server_upgrade_due(
    deployed: &Bound<'_, PyAny>,
    built: &Bound<'_, PyAny>,
    delay_days: &Bound<'_, PyAny>,
    is_admin: bool,
    now: &Bound<'_, PyAny>,
    utc: &Bound<'_, PyAny>,
) -> Option<bool> {
    let delay_days = delay_days
        .cast_exact::<PyInt>()
        .ok()?
        .extract::<i64>()
        .ok()?;
    // Outside the supported timedelta range, leave Python's exception intact.
    if !(-999_999_999..=999_999_999).contains(&delay_days) {
        return None;
    }
    let baseline = utc_microseconds(deployed, utc)?.min(utc_microseconds(built, utc)?);
    let deadline = baseline.checked_add(delay_days.checked_mul(DAY)?)?;
    if !(0..=LAST_DATETIME).contains(&deadline) {
        return None;
    }
    let deadline = deadline.checked_add(if is_admin { 0 } else { 30 * DAY })?;
    if deadline > LAST_DATETIME {
        return None;
    }
    Some(utc_microseconds(now, utc)? > deadline)
}
