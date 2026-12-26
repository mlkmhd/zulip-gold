use std::fs::{self, File, Metadata, OpenOptions};
use std::io;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::Path;

use rustix::fs::{Dir, Mode, OFlags, open, openat};
use rustix::io::Errno;

use super::Result;

const DIRECTORY_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

pub(super) fn open_root(path: &Path) -> Result<File> {
    Ok(File::from(open(path, DIRECTORY_FLAGS, Mode::empty())?))
}

pub(super) fn new_file(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

pub(super) fn check_component(part: &str) -> Result<()> {
    if matches!(part, "" | "." | "..") || part.contains('/') {
        return Err("Expected a relative storage path with normal components".into());
    }
    Ok(())
}

pub(super) fn list_files(root: &File, path: &str) -> Result<Vec<String>> {
    let mut parent = root.try_clone()?;
    for part in path.split('/') {
        check_component(part)?;
        parent = match openat(&parent, part, DIRECTORY_FLAGS, Mode::empty()) {
            Ok(directory) => File::from(directory),
            Err(Errno::NOENT) => return Ok(Vec::new()),
            Err(error) => return Err(error.into()),
        };
    }
    let mut names = Vec::new();
    for entry in Dir::read_from(&parent)? {
        let entry = entry?;
        // Django's local exports use glob, which excludes hidden entries.
        if !entry.file_name().to_bytes().starts_with(b".") {
            names.push(entry.file_name().to_str()?.to_owned());
        }
    }
    names.sort_unstable();
    Ok(names)
}

pub(super) fn copy(root: &File, relative: &str, destination: &Path) -> Result<Metadata> {
    let mut input =
        open_file(root, relative).map_err(|error| format!("Stored file {relative:?}: {error}"))?;
    let before = input.metadata()?;
    if !before.is_file() {
        return Err(format!("Expected a regular stored file: {relative:?}").into());
    }
    fs::create_dir_all(destination.parent().expect("file has a staging parent"))?;
    let mut output = new_file(destination)?;
    let size = io::copy(&mut input, &mut output)?;
    let after = input.metadata()?;
    let modified = before.modified()?;
    if size != before.len() || size != after.len() || modified != after.modified()? {
        return Err(format!("Stored file changed while exporting: {relative:?}").into());
    }
    output.set_modified(modified)?;
    output.sync_all()?;
    Ok(before)
}

fn open_file(root: &File, path: &str) -> Result<File> {
    let mut parent = root.try_clone()?;
    let mut parts = path.split('/').peekable();
    while let Some(part) = parts.next() {
        check_component(part)?;
        if parts.peek().is_none() {
            return Ok(File::from(openat(
                &parent,
                part,
                OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
                Mode::empty(),
            )?));
        }
        parent = File::from(openat(&parent, part, DIRECTORY_FLAGS, Mode::empty())?);
    }
    Err("Expected a nonempty storage path".into())
}
