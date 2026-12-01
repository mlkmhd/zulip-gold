use pyo3::prelude::*;
use pyo3::types::{PySet, PyString};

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

#[pyfunction]
pub(crate) fn is_prepared_subdomain_reserved(
    value: &Bound<'_, PyAny>,
    policy: &Bound<'_, PyAny>,
    zulip_reserved: &Bound<'_, PyAny>,
    generic_reserved: &Bound<'_, PyAny>,
) -> PyResult<Option<bool>> {
    let (Ok(value), Ok(zulip_reserved), Ok(generic_reserved)) = (
        value.cast_exact::<PyString>(),
        zulip_reserved.cast_exact::<PySet>(),
        generic_reserved.cast_exact::<PySet>(),
    ) else {
        return Ok(None);
    };
    let Ok(name) = value.to_str() else {
        return Ok(None);
    };
    let py = value.py();
    if value
        .as_any()
        .eq(policy.getattr(pyo3::intern!(py, "SOCIAL_AUTH_SUBDOMAIN"))?)?
        || value
            .as_any()
            .eq(policy.getattr(pyo3::intern!(py, "SELF_HOSTING_MANAGEMENT_SUBDOMAIN"))?)?
    {
        return Ok(Some(true));
    }
    let singular = name.strip_suffix('s');
    for group in [zulip_reserved, generic_reserved] {
        if group.contains(value)? {
            return Ok(Some(true));
        }
        if let Some(singular) = singular
            && group.contains(singular)?
        {
            return Ok(Some(true));
        }
    }
    Ok(Some(
        policy
            .getattr(pyo3::intern!(py, "CORPORATE_ENABLED"))?
            .is_truthy()?
            && (name.contains("zulip") || name.contains("kandra")),
    ))
}
