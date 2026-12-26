use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions, Permissions};
use std::io::{self, Write};
use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Component, Path, PathBuf};

use flate2::{Compression, read::MultiGzDecoder, write::GzEncoder};
use rustix::fs::{CWD, Mode, OFlags, RenameFlags, open, renameat_with};
use tar::{Archive, Builder};
use tempfile::{NamedTempFile, TempDir};

use super::{Result, output_parent};

pub(super) fn private_directory(parent: &Path) -> io::Result<TempDir> {
    tempfile::Builder::new()
        .permissions(Permissions::from_mode(0o700))
        .tempdir_in(parent)
}

pub(super) fn write(output: &Path, entries: &[(&Path, &Path)]) -> Result<()> {
    let mut temporary = NamedTempFile::new_in(output_parent(output))?;
    let mut archive = Builder::new(GzEncoder::new(
        temporary.as_file_mut(),
        Compression::default(),
    ));
    archive.follow_symlinks(false);
    archive.sparse(false);
    for &(source, name) in entries {
        append_tree(&mut archive, source, name)?;
    }
    archive.into_inner()?.finish()?;
    temporary.as_file().sync_all()?;
    temporary.persist_noclobber(output)?;
    Ok(())
}

fn append_tree<W: Write>(archive: &mut Builder<W>, source: &Path, name: &Path) -> Result<()> {
    let kind = source.symlink_metadata()?.file_type();
    if kind.is_dir() {
        archive.append_dir(name, source)?;
        for child in fs::read_dir(source)? {
            let child = child?;
            append_tree(archive, &child.path(), &name.join(child.file_name()))?;
        }
    } else if kind.is_file() {
        let mut file = File::from(open(
            source,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )?);
        if !file.metadata()?.is_file() {
            return Err(format!("Unsupported backup entry: {}", source.display()).into());
        }
        archive.append_file(name, &mut file)?;
    } else {
        return Err(format!("Unsupported backup entry: {}", source.display()).into());
    }
    Ok(())
}

pub(super) fn unpack<T>(
    input: &Path,
    destination: &Path,
    map_path: impl FnMut(&Path, bool) -> Result<PathBuf>,
    validate: impl FnOnce(&Path) -> Result<T>,
) -> Result<T> {
    let mut map_path = map_path;
    if destination.symlink_metadata().is_ok() {
        return Err(format!("Destination already exists: {}", destination.display()).into());
    }

    let scratch = private_directory(output_parent(destination))?;
    let mut archive = Archive::new(MultiGzDecoder::new(File::open(input)?));
    let mut seen = BTreeSet::new();
    let mut has_files = false;
    for entry in archive.entries()? {
        let mut entry = entry?;
        let kind = entry.header().entry_type();
        let name = entry.path()?;
        if !kind.is_dir() && !kind.is_file() {
            return Err(format!("Unsupported archive entry: {}", name.display()).into());
        }
        let relative = map_path(&name, kind.is_dir())?;
        let output = scratch.path().join(&relative);
        if !seen.insert(relative) {
            return Err(format!("Duplicate archive entry: {}", name.display()).into());
        }

        if kind.is_dir() {
            if entry.size() != 0 {
                return Err(format!("Archive directory has file data: {}", name.display()).into());
            }
            fs::create_dir_all(output)?;
        } else {
            fs::create_dir_all(output.parent().expect("file has a staging parent"))?;
            let mut file = OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(output)?;
            io::copy(&mut entry, &mut file)?;
            has_files = true;
        }
    }
    // Read through the gzip trailer, including its integrity check.
    io::copy(&mut archive.into_inner(), &mut io::sink())?;

    if !has_files {
        return Err("Archive contains no files".into());
    }
    let result = validate(scratch.path())?;
    publish_directory(&scratch, destination)?;
    Ok(result)
}

pub(super) fn publish_directory(scratch: &TempDir, destination: &Path) -> Result<()> {
    renameat_with(
        CWD,
        scratch.path(),
        CWD,
        destination,
        RenameFlags::NOREPLACE,
    )?;
    Ok(())
}

pub(super) fn relative_path(path: &Path) -> Result<PathBuf> {
    let mut parts = path.components().peekable();
    if parts.peek() == Some(&Component::CurDir) {
        parts.next();
    }
    let mut relative = PathBuf::new();
    for part in parts {
        let Component::Normal(name) = part else {
            return Err(format!("Expected a relative archive path: {}", path.display()).into());
        };
        relative.push(name);
    }
    Ok(relative)
}
