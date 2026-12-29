use pyo3::prelude::*;
use pyo3::types::{PyDict, PyList, PySet, PyString};

#[pyfunction]
pub(crate) fn group_slack_reaction_users<'py>(
    reactions: &Bound<'py, PyAny>,
) -> PyResult<Option<Bound<'py, PyDict>>> {
    let Ok(reactions) = reactions.cast_exact::<PyList>() else {
        return Ok(None);
    };
    let grouped = PyDict::new(reactions.py());
    for reaction in reactions.iter() {
        let Ok(reaction) = reaction.cast_exact::<PyDict>() else {
            return Ok(None);
        };
        let Some(name) = reaction.get_item("name")? else {
            return Ok(None);
        };
        let Ok(name) = name.cast_exact::<PyString>() else {
            return Ok(None);
        };
        let Ok(name) = name.to_str() else {
            return Ok(None);
        };
        let Some(users) = reaction.get_item("users")? else {
            return Ok(None);
        };
        let Ok(users) = users.cast_exact::<PyList>() else {
            return Ok(None);
        };
        let name = name.split_once("::").map_or(name, |(base, _)| base);
        let group = if let Some(group) = grouped.get_item(name)? {
            group.cast_into_exact::<PySet>()?
        } else {
            let group = PySet::empty(grouped.py())?;
            grouped.set_item(name, &group)?;
            group
        };
        group.call_method1("update", (users,))?;
    }
    Ok(Some(grouped))
}

type Classification<'py> = (Option<Bound<'py, PyAny>>, Option<bool>);

#[pyfunction]
pub(crate) fn classify_imported_reaction_emoji<'py>(
    name: &Bound<'py, PyAny>,
    realm_emoji: &Bound<'py, PyDict>,
    unicode_emoji: &Bound<'py, PyDict>,
    prefer_realm: bool,
) -> PyResult<Option<Classification<'py>>> {
    let Ok(name) = name.cast_exact::<PyString>() else {
        return Ok(None);
    };
    // Use Python keys and values directly; custom emoji IDs need not fit a
    // machine integer, and dictionary lookup does not transcode names.
    let candidates = if prefer_realm {
        [(realm_emoji, true), (unicode_emoji, false)]
    } else {
        [(unicode_emoji, false), (realm_emoji, true)]
    };
    for (catalog, is_realm) in candidates {
        if let Some(code) = catalog.get_item(name)? {
            return Ok(Some((Some(code), Some(is_realm))));
        }
    }
    Ok(Some((None, None)))
}
