//! Render validated Radarr event messages.

use pyo3::prelude::*;
use pyo3::types::{PyDict, PyString};

#[pyfunction]
pub(crate) fn render_prepared_radarr(event: &str, fields: &Bound<'_, PyDict>) -> Option<String> {
    let get = |key| -> Option<String> {
        let value = fields.get_item(key).ok()??;
        Some(value.cast::<PyString>().ok()?.to_str().ok()?.to_owned())
    };
    Some(match event {
        "health" => format!("{}.", get("message")?),
        "update" => format!(
            "Radarr was updated from {} to {}.",
            get("previous_version")?,
            get("new_version")?
        ),
        "rename" => format!("The movie {} has been renamed.", get("movie_title")?),
        "import" => format!("The movie {} has been imported.", get("movie_title")?),
        "upgrade" => format!(
            "The movie {} has been upgraded from {} to {}.",
            get("movie_title")?,
            get("old_quality")?,
            get("new_quality")?
        ),
        "grab" => format!("The movie {} has been grabbed.", get("movie_title")?),
        "delete" => format!(
            "The movie {} was deleted; its files were {} deleted.",
            get("movie_title")?,
            get("deleted_files")?
        ),
        "file-delete" => format!(
            "A file with quality {} for the movie {} was deleted, {}.",
            get("quality")?,
            get("movie_title")?,
            get("reason")?
        ),
        "add" => format!("The movie {} was added.", get("movie_title")?),
        _ => return None,
    })
}
