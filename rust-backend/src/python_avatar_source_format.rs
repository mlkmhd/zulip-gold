//! Plan and format prepared avatar sources without storage access.

use pyo3::prelude::*;
use pyo3::types::{PyBool, PyInt, PyString};

use crate::avatar_source_plan::{AvatarSourcePlan, select};
use crate::python_text_bytes::{python_string_bytes, python_string_from_bytes};

#[pyfunction]
pub(crate) fn select_prepared_avatar_source(
    source: &Bound<'_, PyAny>,
    client_gravatar: &Bound<'_, PyAny>,
) -> Option<&'static str> {
    let source = source.cast_exact::<PyString>().ok()?.to_str().ok()?;
    let client_gravatar = client_gravatar.cast_exact::<PyBool>().ok()?.is_true();
    Some(match select(source, client_gravatar) {
        AvatarSourcePlan::ClientGravatar => "client",
        AvatarSourcePlan::Stored => "stored",
        AvatarSourcePlan::ServerDefault => "server",
    })
}

#[pyfunction]
pub(crate) fn format_prepared_static_avatar_file<'py>(
    path: &Bound<'py, PyAny>,
    medium: &Bound<'py, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let path = path.cast_exact::<PyString>().ok()?;
    let medium = medium.cast_exact::<PyBool>().ok()?.is_true();
    let suffix: &[u8] = if medium { b"-medium.png" } else { b".png" };
    let path_bytes = python_string_bytes(path)?;
    python_string_from_bytes(path.py(), &[path_bytes.as_ref(), suffix].concat())
}

#[pyfunction]
pub(crate) fn format_prepared_gravatar_url<'py>(
    avatar_hash: &Bound<'py, PyAny>,
    medium: &Bound<'py, PyAny>,
    medium_size: &Bound<'py, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let avatar_hash = avatar_hash.cast_exact::<PyString>().ok()?;
    let medium = medium.cast_exact::<PyBool>().ok()?.is_true();
    let encoded = python_string_bytes(avatar_hash)?;
    let mut url = [
        b"https://secure.gravatar.com/avatar/".as_slice(),
        encoded.as_ref(),
        b"?d=identicon",
    ]
    .concat();
    if medium {
        let size = medium_size.cast_exact::<PyInt>().ok()?.str().ok()?;
        url.extend_from_slice(b"&s=");
        url.extend_from_slice(&python_string_bytes(&size)?);
    }
    python_string_from_bytes(avatar_hash.py(), &url)
}
