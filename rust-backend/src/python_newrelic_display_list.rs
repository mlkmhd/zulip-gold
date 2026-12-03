//! Literal joining of already prepared New Relic display fragments.
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyList, PyString};

use crate::python_text_bytes::{python_string_bytes, python_string_from_bytes};

#[pyfunction]
pub(crate) fn join_newrelic_display_list<'py>(
    py: Python<'py>,
    values: &Bound<'py, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let values = values.cast_exact::<PyList>().ok()?;
    // Match the plain Python join's singleton identity without processing text.
    if values.len() == 1 {
        return values.get_item(0).ok()?.cast_into_exact().ok();
    }
    let mut output = Vec::new();
    for (index, value) in values.iter().enumerate() {
        if index != 0 {
            output.extend_from_slice(b", ");
        }
        output.extend_from_slice(&python_string_bytes(value.cast_exact::<PyString>().ok()?)?);
    }
    python_string_from_bytes(py, &output)
}

#[pyfunction]
pub(crate) fn render_prepared_newrelic_notice<'py>(
    py: Python<'py>,
    kind: &Bound<'py, PyAny>,
    fields: &Bound<'py, PyDict>,
) -> Option<Bound<'py, PyString>> {
    let kind = kind.cast_exact::<PyString>().ok()?.to_str().ok()?;
    let mut output = Vec::new();
    let mut push = |literal: &[u8], key: &str| {
        output.extend_from_slice(literal);
        let value = fields
            .get_item(key)
            .ok()??
            .cast_into_exact::<PyString>()
            .ok()?;
        output.extend_from_slice(&python_string_bytes(&value)?);
        Some(())
    };
    match kind {
        "missing" => {
            push(b"\n:danger: A New Relic [incident](", "url")?;
            push(
                b") updated\n\n**Warning**: Unable to use the default notification format \
                  because at least one expected field was missing from the incident payload. \
                  See [New Relic integration documentation](/integrations/newrelic).\n\n\
                  **Missing fields**: ",
                "formatted_missing_fields",
            )?;
            output.push(b'\n');
        }
        "details" => {
            push(b"\n- **Alert policies**: ", "alert_policy")?;
            push(b"\n- **Conditions**: ", "conditions")?;
            push(b"\n- **Total incidents**: ", "total_incidents")?;
            push(b"\n- **Incident created at**: ", "time_created")?;
            output.push(b'\n');
        }
        "incident" => {
            push(b"\n", "priority_symbol")?;
            push(b" **[", "title")?;
            push(b"](", "incident_url")?;
            push(b")**\n\n\x60\x60\x60quote\n**Priority**: ", "priority")?;
            push(b"\n**State**: ", "state")?;
            push(b"\n**Updated at**: ", "time_updated")?;
            push(b"\n", "owner")?;
            push(
                b"\n\x60\x60\x60\n\n\x60\x60\x60spoiler :file: Incident details\n",
                "details",
            )?;
            output.extend_from_slice(b"\n\x60\x60\x60\n");
        }
        _ => return None,
    }
    python_string_from_bytes(py, &output)
}
