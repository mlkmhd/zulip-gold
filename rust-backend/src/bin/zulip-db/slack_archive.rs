use std::{
    collections::BTreeSet,
    fs::{self, File, OpenOptions},
    io::{self, Read},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

use zip::ZipArchive;

use super::{Result, archive, output_parent};

const ONE_GIB: u64 = 1024 * 1024 * 1024;
const INVALID_EXPORT: &str = "Uploaded zip file is not a valid Slack export.";

pub(super) fn unpack(input: &Path, destination: &Path) -> Result<()> {
    let file = File::open(input)?;
    let limit = ONE_GIB.max(file.metadata()?.len().saturating_mul(10));
    let mut zip = ZipArchive::new(file)?;
    let mut entries = Vec::new();
    let mut seen = BTreeSet::new();
    let mut total: u64 = 0;
    for index in 0..zip.len() {
        let entry = zip.by_index(index)?;
        // Slack exports can have UTF-8 names without setting the corresponding ZIP flag.
        let name = std::str::from_utf8(entry.name_raw()).map_err(|_| INVALID_EXPORT)?;
        let directory = entry.is_dir();
        let path = entry_path(name, directory).ok_or(INVALID_EXPORT)?;
        let size = entry.size();
        if entry.is_symlink() || (directory && size != 0) || !seen.insert(path.clone()) {
            return Err(INVALID_EXPORT.into());
        }
        total = total
            .checked_add(size)
            .filter(|size| *size <= limit)
            .ok_or(INVALID_EXPORT)?;
        entries.push((path, directory, size));
    }
    if entries.iter().all(|(_, directory, _)| *directory) {
        return Err(INVALID_EXPORT.into());
    }

    let staging = archive::private_directory(output_parent(destination))?;
    for (index, (path, directory, size)) in entries.into_iter().enumerate() {
        let target = staging.path().join(path);
        if directory {
            fs::create_dir_all(target)?;
            continue;
        }
        fs::create_dir_all(target.parent().expect("export file has a staging parent"))?;
        let mut output = OpenOptions::new()
            .mode(0o600)
            .create_new(true)
            .write(true)
            .open(target)?;
        let entry = zip.by_index(index)?;
        if io::copy(&mut entry.take(size.saturating_add(1)), &mut output)? != size {
            return Err(INVALID_EXPORT.into());
        }
    }
    archive::publish_directory(&staging, destination)
}

fn entry_path(name: &str, directory: bool) -> Option<PathBuf> {
    let name = if directory {
        name.strip_suffix('/')?
    } else {
        name
    };
    let parts: Vec<_> = name.split('/').collect();
    if parts.iter().any(|part| {
        part.is_empty() || matches!(*part, "." | "..") || part.contains(['\\', '\0', '\n', '\r'])
    }) || (directory && parts.len() != 1)
        || (!directory && (parts.len() > 2 || !parts.last()?.ends_with(".json")))
    {
        return None;
    }
    Some(parts.iter().collect())
}
