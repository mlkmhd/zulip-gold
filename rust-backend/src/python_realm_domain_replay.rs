//! Apply already selected organization-domain events to the registration list.

use pyo3::prelude::*;
use pyo3::types::{PyList, PyString};

use crate::python_schedule_replay::fields;

#[pyfunction]
pub(crate) fn replay_realm_domain_event<'py>(
    py: Python<'py>,
    selected: &Bound<'py, PyAny>,
    event: &Bound<'py, PyAny>,
) -> PyResult<Option<Bound<'py, PyList>>> {
    let (Ok(rows), Some(event)) = (selected.cast_exact::<PyList>(), fields(event)) else {
        return Ok(None);
    };
    let (Some(kind), Some(op)) = (event.get_item("type")?, event.get_item("op")?) else {
        return Ok(None);
    };
    if !kind.is_exact_instance_of::<PyString>() || !kind.eq("realm_domains")? {
        return Ok(None);
    }
    let Ok(op) = op.cast_exact::<PyString>() else {
        return Ok(None);
    };
    match op.to_str().ok() {
        Some("add") => {
            let Some(row) = event.get_item("realm_domain")? else {
                return Ok(None);
            };
            rows.append(row)?;
            Ok(Some(rows.clone()))
        }
        Some("change") => {
            if rows.is_empty() {
                return Ok(Some(rows.clone()));
            }
            let Some(incoming) = event.get_item("realm_domain")? else {
                return Ok(None);
            };
            let Some(incoming) = fields(&incoming) else {
                return Ok(None);
            };
            let Some(domain) = incoming.get_item("domain")? else {
                return Ok(None);
            };
            if !domain.is_exact_instance_of::<PyString>() {
                return Ok(None);
            }
            let mut changed = Vec::new();
            for row in rows.iter() {
                let Some(row) = fields(&row) else {
                    return Ok(None);
                };
                let Some(row_domain) = row.get_item("domain")? else {
                    return Ok(None);
                };
                if !row_domain.is_exact_instance_of::<PyString>() {
                    return Ok(None);
                }
                if row_domain.eq(&domain)? {
                    changed.push(row.clone());
                }
            }
            if !changed.is_empty() {
                let Some(value) = incoming.get_item("allow_subdomains")? else {
                    return Ok(None);
                };
                for row in changed {
                    row.set_item("allow_subdomains", &value)?;
                }
            }
            Ok(Some(rows.clone()))
        }
        Some("remove") => {
            if rows.is_empty() {
                return Ok(Some(PyList::empty(py)));
            }
            let Some(domain) = event.get_item("domain")? else {
                return Ok(None);
            };
            if !domain.is_exact_instance_of::<PyString>() {
                return Ok(None);
            }
            let mut retained = Vec::new();
            for row in rows.iter() {
                let Some(fields) = fields(&row) else {
                    return Ok(None);
                };
                let Some(row_domain) = fields.get_item("domain")? else {
                    return Ok(None);
                };
                if !row_domain.is_exact_instance_of::<PyString>() {
                    return Ok(None);
                }
                if !row_domain.eq(&domain)? {
                    retained.push(row);
                }
            }
            Ok(Some(PyList::new(py, retained)?))
        }
        _ => Ok(None),
    }
}
