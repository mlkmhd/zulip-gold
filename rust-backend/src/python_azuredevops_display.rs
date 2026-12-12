//! Prepare Azure DevOps webhook display fields after Django validates them.

use pyo3::prelude::*;

#[pyfunction]
pub(crate) fn build_azuredevops_commit_url(repository: &str, commit: &str) -> String {
    format!("{repository}/commit/{commit}")
}

#[pyfunction]
pub(crate) fn build_azuredevops_compare_url(repository: &str, before: &str, after: &str) -> String {
    format!("{repository}/branchCompare?baseVersion=GC{before}&targetVersion=GC{after}&_a=files")
}

#[pyfunction]
pub(crate) fn normalize_azuredevops_branch(branch: &str) -> String {
    branch.replace("refs/heads/", "")
}
