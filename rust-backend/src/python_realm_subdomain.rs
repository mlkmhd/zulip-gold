use pyo3::prelude::*;
use pyo3::types::{PySet, PyString};

use crate::realm_subdomain::{
    Availability, Gate, ReservationSet, classify, decide_lookup, is_reserved,
};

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
    let Some(gate) = classify(name, root) else {
        return Ok(None);
    };
    let outcome = match gate {
        Gate::Ready(outcome) => outcome,
        Gate::Root => Availability::from_available(root_available.call0()?.is_truthy()?),
        Gate::Lookup => decide_lookup(
            occupied.call1((value,))?.is_truthy()?,
            allow_reserved,
            || reserved.call1((value,))?.is_truthy(),
        )?,
    };
    Ok(Some(outcome.as_str()))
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
    let result =
        is_reserved(
            name,
            || {
                Ok::<_, PyErr>(
                    value
                        .as_any()
                        .eq(policy.getattr(pyo3::intern!(py, "SOCIAL_AUTH_SUBDOMAIN"))?)?
                        || value.as_any().eq(policy
                            .getattr(pyo3::intern!(py, "SELF_HOSTING_MANAGEMENT_SUBDOMAIN"))?)?,
                )
            },
            |group, candidate| match group {
                ReservationSet::Zulip => zulip_reserved.contains(candidate),
                ReservationSet::Generic => generic_reserved.contains(candidate),
            },
            || {
                policy
                    .getattr(pyo3::intern!(py, "CORPORATE_ENABLED"))?
                    .is_truthy()
            },
        )?;
    Ok(Some(result))
}
