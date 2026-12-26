use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Write};
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};

use rustix::fs::{Mode, OFlags, open, openat};
use serde::{Deserialize, Serialize};

use super::Result;

const DIRECTORY_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

#[derive(Deserialize)]
struct Attachment {
    path_id: String,
    realm: i64,
    owner: i64,
}

#[derive(Serialize)]
struct Upload<'a> {
    realm_id: i64,
    user_profile_id: i64,
    s3_path: &'a str,
    path: &'a str,
    size: u64,
    last_modified: f64,
    content_type: Option<&'a str>,
}

pub(super) struct Export {
    source: File,
    uploads: PathBuf,
    attachments: BufWriter<File>,
    records: BufWriter<File>,
    has_attachment: bool,
}

impl Export {
    pub(super) fn new(source: &Path, directory: &Path) -> Result<Self> {
        let source = File::from(open(source, DIRECTORY_FLAGS, Mode::empty())?);
        let uploads = directory.join("uploads");
        fs::create_dir(&uploads)?;
        let mut attachments = BufWriter::new(new_file(&directory.join("attachment.json"))?);
        attachments.write_all(b"{\"zerver_attachment\":[")?;
        let mut records = BufWriter::new(new_file(&uploads.join("records.json"))?);
        records.write_all(b"[")?;
        Ok(Self {
            source,
            uploads,
            attachments,
            records,
            has_attachment: false,
        })
    }

    pub(super) fn write(&mut self, json: &str) -> Result<()> {
        let attachment: Attachment = serde_json::from_str(json)?;
        let path = &attachment.path_id;
        let mut input =
            open_upload(&self.source, path).map_err(|error| format!("Upload {path:?}: {error}"))?;
        let metadata = input.metadata()?;
        if !metadata.is_file() {
            return Err(format!("Expected a regular upload: {path:?}").into());
        }
        let output = self.uploads.join(path);
        fs::create_dir_all(output.parent().expect("upload has a staging parent"))?;
        let mut output = new_file(&output)?;
        let size = io::copy(&mut input, &mut output)?;
        let after = input.metadata()?;
        let modified = metadata.modified()?;
        if size != metadata.len() || size != after.len() || modified != after.modified()? {
            return Err(format!("Upload changed while exporting: {path:?}").into());
        }
        output.set_modified(modified)?;
        output.sync_all()?;

        if self.has_attachment {
            self.attachments.write_all(b",")?;
            self.records.write_all(b",")?;
        }
        self.attachments.write_all(json.as_bytes())?;
        serde_json::to_writer(
            &mut self.records,
            &Upload {
                realm_id: attachment.realm,
                user_profile_id: attachment.owner,
                s3_path: path,
                path,
                size,
                last_modified: metadata.mtime() as f64 + metadata.mtime_nsec() as f64 / 1e9,
                content_type: None,
            },
        )?;
        self.has_attachment = true;
        Ok(())
    }

    pub(super) fn finish(mut self) -> Result<()> {
        self.attachments.write_all(b"]}\n")?;
        self.records.write_all(b"]\n")?;
        for mut file in [self.attachments, self.records] {
            file.flush()?;
            file.get_ref().sync_all()?;
        }
        Ok(())
    }
}

fn new_file(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

fn open_upload(root: &File, path: &str) -> Result<File> {
    let mut parent = root.try_clone()?;
    let mut parts = path.split('/').peekable();
    while let Some(part) = parts.next() {
        if matches!(part, "" | "." | "..") {
            return Err("Expected a relative upload path with normal components".into());
        }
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
    Err("Expected a nonempty upload path".into())
}
