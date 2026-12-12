//! Format notifications for prepared Linear comments.
use pyo3::prelude::*;
use pyo3::types::PyString;

use crate::python_text_bytes::{python_string_bytes, python_string_from_bytes};

#[pyfunction]
#[pyo3(signature = (user, action=None, url=None, title=None, body=None))]
pub(crate) fn render_prepared_linear_comment<'py>(
    user: &Bound<'py, PyAny>,
    action: Option<&Bound<'py, PyAny>>,
    url: Option<&Bound<'py, PyAny>>,
    title: Option<&Bound<'py, PyAny>>,
    body: Option<&Bound<'py, PyAny>>,
) -> Option<Bound<'py, PyString>> {
    let mut rendered = python_string_bytes(user.cast_exact::<PyString>().ok()?)?.into_owned();
    match (action, url, title, body) {
        (None, None, None, None) => rendered.extend_from_slice(b" has removed a comment."),
        (Some(action), Some(url), Some(title), Some(body)) => {
            rendered.extend_from_slice(b" [");
            rendered
                .extend_from_slice(&python_string_bytes(action.cast_exact::<PyString>().ok()?)?);
            rendered.extend_from_slice(b"](");
            rendered.extend_from_slice(&python_string_bytes(url.cast_exact::<PyString>().ok()?)?);
            rendered.extend_from_slice(b") on issue **");
            rendered.extend_from_slice(&python_string_bytes(title.cast_exact::<PyString>().ok()?)?);
            rendered.extend_from_slice(b"**:\n~~~ quote\n");
            rendered.extend_from_slice(&python_string_bytes(body.cast_exact::<PyString>().ok()?)?);
            rendered.extend_from_slice(b"\n~~~\n");
        }
        _ => return None,
    }
    python_string_from_bytes(user.py(), &rendered)
}
