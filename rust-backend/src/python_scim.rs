use pyo3::prelude::*;
use pyo3::types::{PyDict, PyList, PyString};

#[pyfunction]
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_scim_user<'py>(
    py: Python<'py>,
    schema: &Bound<'py, PyAny>,
    id: &str,
    email: &Bound<'py, PyAny>,
    full_name: &Bound<'py, PyAny>,
    display_name: &Bound<'py, PyAny>,
    formatted: bool,
    active: &Bound<'py, PyAny>,
    role: &Bound<'py, PyAny>,
    meta: &Bound<'py, PyAny>,
) -> PyResult<Option<Bound<'py, PyDict>>> {
    let name = PyDict::new(py);
    if formatted {
        name.set_item("formatted", full_name)?;
    } else {
        let Ok(full_name) = full_name.cast_exact::<PyString>() else {
            return Ok(None);
        };
        let Ok(value) = full_name.to_str() else {
            return Ok(None);
        };
        let (first, last) = value.split_once(' ').unwrap_or((value, ""));
        name.set_item("givenName", first)?;
        name.set_item("familyName", last)?;
    }

    let output = PyDict::new(py);
    output.set_item("schemas", PyList::new(py, [schema])?)?;
    output.set_item("id", id)?;
    output.set_item("userName", email)?;
    output.set_item("name", name)?;
    output.set_item("displayName", display_name)?;
    output.set_item("active", active)?;
    output.set_item("role", role)?;
    output.set_item("meta", meta)?;
    Ok(Some(output))
}

#[pyfunction]
pub(crate) fn build_scim_group<'py>(
    py: Python<'py>,
    schema: &Bound<'py, PyAny>,
    id: &str,
    name: &Bound<'py, PyAny>,
    members: &Bound<'py, PyList>,
    meta: &Bound<'py, PyAny>,
) -> PyResult<Bound<'py, PyDict>> {
    let output = PyDict::new(py);
    output.set_item("id", id)?;
    output.set_item("schemas", PyList::new(py, [schema])?)?;
    output.set_item("displayName", name)?;
    output.set_item("members", members)?;
    output.set_item("meta", meta)?;
    Ok(output)
}
