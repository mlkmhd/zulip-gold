//! Render validated Lidarr notifications with a prepared track listing.

use pyo3::prelude::*;
use pyo3::types::PyString;

#[pyfunction]
pub(crate) fn render_prepared_lidarr(
    event: &str,
    artist: &Bound<'_, PyString>,
    detail: &Bound<'_, PyString>,
) -> Option<String> {
    let artist = artist.to_str().ok()?;
    let detail = detail.to_str().ok()?;
    match event {
        "Grab" => Some(format!("The album {detail} by {artist} has been grabbed.")),
        "Rename" => Some(format!("The artist {artist} has had its tracks renamed.")),
        "Retag" => Some(format!("The artist {artist} has had its tracks retagged.")),
        "Download" => Some(format!(
            "The following tracks by {artist} have been imported:\n{detail}"
        )),
        "Upgrade" => Some(format!(
            "The following tracks by {artist} have been imported due to upgrade:\n{detail}"
        )),
        _ => None,
    }
}
