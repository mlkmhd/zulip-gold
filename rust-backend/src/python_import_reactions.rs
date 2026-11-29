use pyo3::prelude::*;
use pyo3::types::{PyDict, PyString};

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
