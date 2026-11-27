//! Chronological order of already loaded UTC notification message dates.

use pyo3::prelude::*;
use pyo3::types::PyList;

#[pyfunction]
pub(crate) fn order_prepared_notification_dates(
    py: Python<'_>,
    dates: &Bound<'_, PyList>,
) -> Option<Vec<usize>> {
    let module = py.import("datetime").ok()?;
    let datetime = module.getattr("datetime").ok()?;
    let utc = module.getattr("timezone").ok()?.getattr("utc").ok()?;
    let mut rows = Vec::with_capacity(dates.len());
    for (index, date) in dates.iter().enumerate() {
        if !date.get_type().is(&datetime) || !date.getattr("tzinfo").ok()?.is(&utc) {
            return None;
        }
        // Fixed-width ASCII fields preserve chronological ordering in UTC.
        let key: String = date
            .call_method1("isoformat", ("T", "microseconds"))
            .ok()?
            .extract()
            .ok()?;
        rows.push((key, index));
    }
    // Original index is the tie breaker so equal times keep their input order.
    rows.sort_unstable();
    Some(rows.into_iter().map(|(_, index)| index).collect())
}
