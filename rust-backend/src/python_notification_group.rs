//! Select which already-prepared group to display in a notification.

use pyo3::prelude::*;

#[pyfunction]
pub(crate) fn select_prepared_notification_group<'py>(
    candidates: &Bound<'py, PyAny>,
) -> PyResult<Option<Bound<'py, PyAny>>> {
    let mut smallest = None;
    let mut smallest_size = None;
    for candidate in candidates.try_iter()? {
        let candidate = candidate?;
        let size = candidate.getattr("members_count")?.extract::<usize>()?;
        if smallest_size.is_none_or(|previous| size < previous) {
            smallest = Some(candidate);
            smallest_size = Some(size);
        }
    }
    Ok(smallest)
}
