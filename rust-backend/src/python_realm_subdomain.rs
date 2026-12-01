use pyo3::prelude::*;
use pyo3::types::PyString;

#[pyfunction]
pub(crate) fn check_prepared_subdomain_availability(
    value: &Bound<'_, PyAny>,
    root: &str,
    allow_reserved: bool,
    root_available: &Bound<'_, PyAny>,
    occupied: &Bound<'_, PyAny>,
    reserved: &Bound<'_, PyAny>,
) -> PyResult<Option<&'static str>> {
    let Ok(value) = value.cast_exact::<PyString>() else {
        return Ok(None);
    };
    let Ok(name) = value.to_str() else {
        return Ok(None);
    };
    if name == root {
        return Ok(Some(if root_available.call0()?.is_truthy()? {
            "available"
        } else {
            "unavailable"
        }));
    }
    if name.is_empty() {
        return Ok(None);
    }
    if name.starts_with('-') || name.ends_with('-') {
        return Ok(Some("extremal dash"));
    }
    // Python re.match with a trailing '$' allows one final newline.
    let syntax = name.strip_suffix('\n').unwrap_or(name);
    if !syntax
        .bytes()
        .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
    {
        return Ok(Some("bad character"));
    }
    if name.len() < 3 {
        return Ok(Some("too short"));
    }
    if occupied.call1((value,))?.is_truthy()? {
        return Ok(Some("unavailable"));
    }
    if reserved.call1((value,))?.is_truthy()? && !allow_reserved {
        return Ok(Some("reserved"));
    }
    Ok(Some("available"))
}
