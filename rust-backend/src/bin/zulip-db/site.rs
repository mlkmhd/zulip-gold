use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};

use super::{Result, archive, check_status, dump_command, output_parent};

const ROOT: &str = "zulip-backup";

pub(super) fn backup(database: &str, output: &Path, settings: &Path, uploads: &Path) -> Result<()> {
    if output.symlink_metadata().is_ok() {
        return Err(format!("Archive already exists: {}", output.display()).into());
    }
    let parent = output_parent(output).canonicalize()?;
    for directory in [settings, uploads] {
        if !directory.symlink_metadata()?.is_dir() {
            return Err(format!("Expected a directory: {}", directory.display()).into());
        }
        if parent.starts_with(directory.canonicalize()?) {
            return Err("Place the archive outside the settings and uploads directories".into());
        }
    }

    let scratch = archive::private_directory(&parent)?;
    let database_dump = scratch.path().join("database");
    let status = dump_command(database, "directory")
        .arg("--file")
        .arg(&database_dump)
        .status()?;
    check_status(OsStr::new("pg_dump"), status)?;

    let root = Path::new(ROOT);
    archive::write(
        output,
        &[
            (&database_dump, &root.join("database")),
            (settings, &root.join("settings")),
            (uploads, &root.join("uploads")),
        ],
    )
}

pub(super) fn unpack(input: &Path, destination: &Path) -> Result<()> {
    archive::unpack(input, destination, site_path, |directory| {
        let database = directory.join("database");
        if database.exists() && !database.join("toc.dat").is_file() {
            return Err("Site backup database directory is missing toc.dat".into());
        }
        Ok(())
    })
}

fn site_path(path: &Path, is_dir: bool) -> Result<PathBuf> {
    let invalid = || format!("Unexpected site backup path: {}", path.display());
    let relative = archive::relative_path(path)?;
    let mut parts = relative.components().peekable();
    if parts.next() != Some(Component::Normal(OsStr::new(ROOT))) {
        return Err(invalid().into());
    }
    let section = match parts.next() {
        Some(Component::Normal(section)) => section,
        None if is_dir => return Ok(PathBuf::new()),
        _ => return Err(invalid().into()),
    };
    let section_has_children = parts.peek().is_some();
    match section.to_str() {
        Some("database" | "settings" | "uploads" | "zproject")
            if section_has_children || is_dir => {}
        Some("postgres-version" | "zulip-version" | "os-version")
            if !section_has_children && !is_dir => {}
        _ => return Err(invalid().into()),
    }
    Ok(relative.strip_prefix(ROOT)?.to_path_buf())
}
