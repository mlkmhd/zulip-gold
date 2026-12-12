//! Render a validated Beanstalk SVN revision notification.

use pyo3::prelude::*;
use pyo3::types::PyInt;

#[pyfunction]
pub(crate) fn render_prepared_beanstalk_svn(
    author: &str,
    url: &str,
    revision: &Bound<'_, PyInt>,
    message: &str,
) -> Option<(String, String)> {
    let decimal = revision.str().ok()?;
    let revision = decimal.to_str().ok()?;
    let first_line = message.split_once('\n').map_or(message, |(first, _)| first);
    Some((
        format!("svn r{revision}"),
        format!("{author} pushed [revision {revision}]({url}):\n\n> {first_line}"),
    ))
}
