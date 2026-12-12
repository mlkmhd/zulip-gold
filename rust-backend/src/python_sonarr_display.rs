//! Render validated Sonarr messages without narrowing Python episode numbers.

use pyo3::prelude::*;
use pyo3::types::{PyDict, PyInt, PyString};

#[pyfunction]
pub(crate) fn render_prepared_sonarr(event: &str, fields: &Bound<'_, PyDict>) -> Option<String> {
    let get_text = |key| -> Option<String> {
        let value = fields.get_item(key).ok()??;
        Some(value.cast::<PyString>().ok()?.to_str().ok()?.to_owned())
    };
    let get_number = |key| -> Option<String> {
        let value = fields.get_item(key).ok()??;
        Some(
            value
                .cast::<PyInt>()
                .ok()?
                .str()
                .ok()?
                .to_str()
                .ok()?
                .to_owned(),
        )
    };
    match event {
        "health" => return Some(format!("{}.", get_text("message")?)),
        "rename" => {
            return Some(format!(
                "{} episodes have been renamed.",
                get_text("series_title")?
            ));
        }
        "series-delete" => return Some(format!("{} has been deleted.", get_text("series_title")?)),
        "import" | "upgrade" | "grab" | "delete" | "delete-upgrade" => (),
        _ => return None,
    }
    let episode = format!(
        "{} - {}x{} - {}",
        get_text("series_title")?,
        get_number("series_number")?,
        get_number("episode_number")?,
        get_text("episode_name")?
    );
    Some(match event {
        "import" => format!("{episode} has been imported."),
        "upgrade" => format!(
            "{episode} has been upgraded from {} to {}.",
            get_text("old_quality")?,
            get_text("new_quality")?
        ),
        "grab" => format!("{episode} has been grabbed."),
        "delete" => format!("{episode} has been deleted."),
        "delete-upgrade" => format!("{episode} has been deleted due to quality upgrade."),
        _ => return None,
    })
}
