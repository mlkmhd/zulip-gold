//! Render validated Review Board message fields.

use pyo3::prelude::*;
use pyo3::types::{PyDict, PyInt, PyString};

use crate::python_text_bytes::{python_string_bytes, python_string_from_bytes};

#[pyfunction]
pub(crate) fn render_prepared_reviewboard_notice<'py>(
    variant: &str,
    fields: &Bound<'py, PyDict>,
) -> Option<Bound<'py, PyString>> {
    let (keys, parts): (&[&str], &[&[u8]]) = match variant {
        "review" => (
            &[
                "user_name",
                "review_url",
                "id",
                "review_request_title",
                "review_request_url",
                "review_body_top",
            ],
            &[
                b"**",
                b"** [reviewed](",
                b") [#",
                b": ",
                b"](",
                b"):\n\n**Review**:\n``` quote\n",
                b"\n```",
            ],
        ),
        "reply" => (
            &[
                "user_name",
                "reply_url",
                "id",
                "review_request_title",
                "review_request_url",
                "reply_body_top",
            ],
            &[
                b"**",
                b"** [replied](",
                b") to [#",
                b": ",
                b"](",
                b"):\n\n**Reply**:\n``` quote\n",
                b"\n```",
            ],
        ),
        "opened" => (
            &[
                "user_name",
                "id",
                "review_request_title",
                "review_request_url",
                "description",
                "status",
                "targets",
                "extra_info",
            ],
            &[
                b"**",
                b"** opened [#",
                b": ",
                b"](",
                b"):\n\n``` quote\n**Description**: ",
                b"\n**Status**: ",
                b"\n",
                b"\n",
                b"\n```",
            ],
        ),
        "reopened" => (
            &[
                "user_name",
                "id",
                "review_request_title",
                "review_request_url",
                "description",
                "status",
                "targets",
                "extra_info",
            ],
            &[
                b"**",
                b"** reopened [#",
                b": ",
                b"](",
                b"):\n\n``` quote\n**Description**: ",
                b"\n**Status**: ",
                b"\n",
                b"\n",
                b"\n```",
            ],
        ),
        "closed" => (
            &[
                "user_name",
                "id",
                "review_request_title",
                "review_request_url",
                "description",
                "status",
                "targets",
                "extra_info",
            ],
            &[
                b"**",
                b"** closed [#",
                b": ",
                b"](",
                b"):\n\n``` quote\n**Description**: ",
                b"\n**Status**: ",
                b"\n",
                b"\n",
                b"\n```",
            ],
        ),
        _ => return None,
    };
    let mut output = parts[0].to_vec();
    for (key, part) in keys.iter().zip(&parts[1..]) {
        let value = fields.get_item(key).ok()??;
        if *key == "id" {
            let decimal = value.cast::<PyInt>().ok()?.str().ok()?;
            output.extend_from_slice(&python_string_bytes(&decimal)?);
        } else {
            output.extend_from_slice(&python_string_bytes(value.cast::<PyString>().ok()?)?);
        }
        output.extend_from_slice(part);
    }
    python_string_from_bytes(fields.py(), &output)
}
