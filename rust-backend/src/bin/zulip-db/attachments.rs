use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::{Result, local_files};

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
        let source = local_files::open_root(source)?;
        let uploads = directory.join("uploads");
        fs::create_dir(&uploads)?;
        let mut attachments =
            BufWriter::new(local_files::new_file(&directory.join("attachment.json"))?);
        attachments.write_all(b"{\"zerver_attachment\":[")?;
        let mut records = BufWriter::new(local_files::new_file(&uploads.join("records.json"))?);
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
        let metadata = local_files::copy(&self.source, path, &self.uploads.join(path))?;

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
                size: metadata.len(),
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
