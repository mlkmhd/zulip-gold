//! Sort indices of supplied display-only member IDs, separately per group.

use pyo3::prelude::*;
use pyo3::types::{PyInt, PyList, PySet, PyTuple};

#[pyfunction]
pub(crate) fn plan_display_recipient_order(groups: &Bound<'_, PyAny>) -> Option<Vec<Vec<usize>>> {
    let groups = groups.cast_exact::<PyList>().ok()?;
    let mut output = Vec::with_capacity(groups.len());
    for group in groups.iter() {
        let group = group.cast_exact::<PyTuple>().ok()?;
        let mut positions = Vec::with_capacity(group.len());
        for (position, member) in group.iter().enumerate() {
            let member = member.cast_exact::<PyInt>().ok()?.extract::<i64>().ok()?;
            positions.push((member, position));
        }
        positions.sort_unstable_by_key(|&(member, _)| member);
        if positions.windows(2).any(|pair| pair[0].0 == pair[1].0) {
            return None;
        }
        output.push(
            positions
                .into_iter()
                .map(|(_, position)| position)
                .collect(),
        );
    }
    Some(output)
}

type RecipientPartitions<'py> = (Bound<'py, PySet>, Bound<'py, PySet>);

#[pyfunction]
pub(crate) fn partition_prepared_display_recipients<'py>(
    recipients: &Bound<'py, PyAny>,
    stream_type: &Bound<'py, PyAny>,
) -> Option<RecipientPartitions<'py>> {
    let recipients = recipients.cast_exact::<PySet>().ok()?;
    let stream_type = stream_type.cast_exact::<PyInt>().ok()?;
    let channels = PySet::empty(recipients.py()).ok()?;
    for row in recipients.iter() {
        let row = row.cast_exact::<PyTuple>().ok()?;
        if row.len() != 3 || !row.iter().all(|field| field.cast_exact::<PyInt>().is_ok()) {
            return None;
        }
        if row.get_item(1).ok()?.eq(stream_type).ok()? {
            channels.add(row).ok()?;
        }
    }
    // Keep Python set ordering of the remaining prepared tuples, so the two
    // existing cache consumers observe the same set iteration semantics.
    let others = recipients
        .call_method1("difference", (&channels,))
        .ok()?
        .cast_into_exact::<PySet>()
        .ok()?;
    Some((channels, others))
}
