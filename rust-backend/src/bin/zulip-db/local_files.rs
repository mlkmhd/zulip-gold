use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::Path;

use rustix::fs::{AtFlags, Dir, Mode, OFlags, mkdirat, open, openat, renameat, unlinkat};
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

pub(super) fn read_optional(root: &File, relative: &str) -> Result<Option<Vec<u8>>> {
    let Some(mut file) = open_optional(root, relative)? else {
        return Ok(None);
    };
    let mut data = Vec::new();
    file.read_to_end(&mut data)?;
    Ok(Some(data))
}

pub(super) fn open_optional(root: &File, relative: &str) -> Result<Option<File>> {
    let file = match open_file(root, relative) {
        Ok(file) => file,
        Err(error) if error.downcast_ref::<Errno>() == Some(&Errno::NOENT) => return Ok(None),
        Err(error) => return Err(format!("Stored file {relative:?}: {error}").into()),
    };
    if !file.metadata()?.is_file() {
        return Err(format!("Expected a regular stored file: {relative:?}").into());
    }
    Ok(Some(file))
}

pub(super) fn replace_still(root: &File, images: &str, name: &str, data: &[u8]) -> Result<()> {
    check_component(name)?;
    let mut directory = root.try_clone()?;
    for part in images.split('/') {
        check_component(part)?;
        directory = File::from(openat(&directory, part, DIRECTORY_FLAGS, Mode::empty())?);
    }
    match mkdirat(&directory, "still", Mode::from_bits_truncate(0o755)) {
        Ok(()) | Err(Errno::EXIST) => {}
        Err(error) => return Err(error.into()),
    }
    let directory = File::from(openat(&directory, "still", DIRECTORY_FLAGS, Mode::empty())?);
    replace_at(&directory, name, data)
}

pub(super) fn replace_image(root: &File, images: &str, name: &str, data: &[u8]) -> Result<()> {
    check_component(name)?;
    let mut directory = root.try_clone()?;
    for part in images.split('/') {
        check_component(part)?;
        match mkdirat(&directory, part, Mode::from_bits_truncate(0o755)) {
            Ok(()) | Err(Errno::EXIST) => {}
            Err(error) => return Err(error.into()),
        }
        directory = File::from(openat(&directory, part, DIRECTORY_FLAGS, Mode::empty())?);
    }
    replace_at(&directory, name, data)
}

fn replace_at(directory: &File, name: &str, data: &[u8]) -> Result<()> {
    let temporary = format!(".zulip-image-{:032x}", rand::random::<u128>());
    let mut output = File::from(openat(
        directory,
        temporary.as_str(),
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC, // codespell:ignore wronly
        Mode::from_bits_truncate(0o644),
    )?);
    let result = (|| -> Result<()> {
        output.write_all(data)?;
        output.sync_all()?;
        renameat(directory, temporary.as_str(), directory, name)?;
        directory.sync_all()?;
        Ok(())
    })();
    if result.is_err() {
        let _ = unlinkat(directory, temporary.as_str(), AtFlags::empty());
    }
    result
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
