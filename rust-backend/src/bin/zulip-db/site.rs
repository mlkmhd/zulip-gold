use std::ffi::OsStr;
use std::fs;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt as _;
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

pub(super) fn unpack(input: &Path, destination: &Path, local_recovery: bool) -> Result<()> {
    archive::unpack(input, destination, site_path, |directory| {
        let database = directory.join("database");
        if database.exists() && !database.join("toc.dat").is_file() {
            return Err("Site backup database directory is missing toc.dat".into());
        }
        if local_recovery {
            normalize_legacy_uploads(directory)?;
        }
        Ok(())
    })
}

fn normalize_legacy_uploads(site: &Path) -> Result<()> {
    let uploads = site.join("uploads");
    let legacy_avatars = uploads.join("avatars");
    let avatars = uploads.join("user_avatars");
    let salt = uploads.join(".avatar-salt");
    if legacy_avatars.exists() && (avatars.exists() || salt.exists()) {
        return Err("The archive mixes legacy and native avatar storage".into());
    }
    let legacy = legacy_avatars.exists()
        || (site.join("postgres-version").is_file() && site.join("zulip-version").is_file());
    if !legacy || !uploads.is_dir() {
        return Ok(());
    }
    if legacy_avatars.exists() {
        if !legacy_avatars.is_dir() {
            return Err("Expected a directory for legacy avatars".into());
        }
        let settings = site.join("settings/zulip-secrets.conf");
        let settings = fs::read_to_string(settings).map_err(|error| {
            format!("Could not read the backup's Zulip secrets settings: {error}")
        })?;
        let value = legacy_avatar_salt(&settings)?;
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(salt)?
            .write_all(value.as_bytes())?;
        fs::rename(legacy_avatars, avatars)?;
    }
    let files = uploads.join("files");
    if files.is_dir() {
        clear_legacy_upload_metadata(&files, &files)?;
    }
    Ok(())
}

fn legacy_avatar_salt(settings: &str) -> Result<&str> {
    let mut secrets = false;
    let mut salt = None;
    for line in settings.lines().map(str::trim) {
        if let Some(section) = line.strip_prefix('[').and_then(|line| line.split_once(']')) {
            secrets = section.0 == "secrets";
        } else if secrets
            && let Some((key, value)) = line.split_once(['=', ':'])
            && key.trim().eq_ignore_ascii_case("avatar_salt")
        {
            let value = value.trim();
            if value.is_empty()
                || !value
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte))
                || salt.replace(value).is_some()
            {
                return Err(
                    "Expected one generated avatar salt in the backup's Zulip secrets settings"
                        .into(),
                );
            }
        }
    }
    salt.ok_or_else(|| "Missing avatar salt in the backup's Zulip secrets settings".into())
}

fn clear_legacy_upload_metadata(root: &Path, directory: &Path) -> Result<()> {
    const MAX_METADATA_BYTES: u64 = 64 * 1024;
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let path = entry.path();
        let metadata = entry.metadata()?;
        if metadata.is_dir() {
            clear_legacy_upload_metadata(root, &path)?;
        } else if path.extension() == Some(OsStr::new("info"))
            && metadata.len() <= MAX_METADATA_BYTES
            && let Some(id) = path
                .strip_prefix(root)?
                .to_str()
                .and_then(|path| path.strip_suffix(".info"))
            && let Ok(info) = serde_json::from_slice::<serde_json::Value>(&fs::read(&path)?)
            && info["ID"].as_str() == Some(id)
            && info["Storage"]["Type"] == "filestore"
        {
            // Legacy tus metadata can refer to an absolute path on the source host.
            fs::remove_file(path)?;
        }
    }
    Ok(())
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
