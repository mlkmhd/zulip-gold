//! Shape catalog data already chosen by Django for client registration.

use pyo3::prelude::*;
use pyo3::types::{PyBool, PyDict, PyList};

#[pyfunction]
pub(crate) fn build_prepared_embedded_bot_catalog<'py>(
    py: Python<'py>,
    bots: &Bound<'py, PyAny>,
    load_template: &Bound<'py, PyAny>,
) -> PyResult<Bound<'py, PyList>> {
    let rows = PyList::empty(py);
    for bot in bots.try_iter()? {
        let bot = bot?;
        let row = PyDict::new(py);
        row.set_item("name", bot.getattr("name")?)?;
        row.set_item("config", load_template.call1((bot.getattr("name")?,))?)?;
        rows.append(row)?;
    }
    Ok(rows)
}

fn options<'py>(
    py: Python<'py>,
    integration: &Bound<'py, PyAny>,
    attr: &str,
    is_config: bool,
) -> PyResult<Bound<'py, PyList>> {
    let rows = PyList::empty(py);
    if integration.getattr(attr)?.is_truthy()? {
        for option in integration.getattr(attr)?.try_iter()? {
            let option = option?;
            let row = PyDict::new(py);
            row.set_item("key", option.getattr("name")?)?;
            row.set_item("label", option.getattr("label")?)?;
            if is_config {
                row.set_item(
                    "validator",
                    option.getattr("validator")?.getattr("__name__")?,
                )?;
            } else {
                row.set_item("input_type", option.getattr("input_type")?)?;
            }
            rows.append(row)?;
        }
    }
    Ok(rows)
}

#[pyfunction]
pub(crate) fn build_prepared_webhook_bot_catalog<'py>(
    py: Python<'py>,
    integrations: &Bound<'py, PyAny>,
    event_types: &Bound<'py, PyAny>,
) -> PyResult<Bound<'py, PyList>> {
    let rows = PyList::empty(py);
    for integration in integrations.try_iter()? {
        let integration = integration?;
        let legacy = integration.getattr("legacy")?;
        if !legacy.is_exact_instance_of::<PyBool>() || legacy.is_truthy()? {
            continue;
        }
        let row = PyDict::new(py);
        row.set_item("name", integration.getattr("name")?)?;
        row.set_item("display_name", integration.getattr("display_name")?)?;
        row.set_item("all_event_types", event_types.call1((&integration,))?)?;
        row.set_item(
            "config_options",
            options(py, &integration, "config_options", true)?,
        )?;
        row.set_item(
            "url_options",
            options(py, &integration, "url_options", false)?,
        )?;
        rows.append(row)?;
    }
    Ok(rows)
}
