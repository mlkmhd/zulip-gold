use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use time::OffsetDateTime;

use super::{Result, local_files, s3};

#[derive(Deserialize)]
struct Attachment {
    path_id: String,
    realm: i64,
    owner: i64,
    size: i64,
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

#[derive(Serialize)]
struct S3Upload<'a> {
    realm_id: i64,
    user_profile_id: i64,
    s3_path: &'a str,
    path: &'a str,
    bucket: &'a str,
    size: u64,
    last_modified: String,
    content_type: Option<String>,
    md5: Option<String>,
    #[serde(flatten)]
    metadata: BTreeMap<String, Value>,
}

pub(super) enum Location<'a> {
    Local(&'a Path),
    S3(&'a str),
}

enum Source {
    Local(File),
    S3(s3::Bucket),
}

pub(super) struct Export {
    source: Source,
    uploads: PathBuf,
    attachments: BufWriter<File>,
    records: BufWriter<File>,
    has_attachment: bool,
}

impl Export {
    pub(super) fn new(location: Location<'_>, directory: &Path) -> Result<Self> {
        let source = match location {
            Location::Local(path) => Source::Local(local_files::open_root(path)?),
            Location::S3(bucket) => Source::S3(s3::Bucket::from_environment(bucket)?),
        };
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

        if self.has_attachment {
            self.attachments.write_all(b",")?;
            self.records.write_all(b",")?;
        }
        self.attachments.write_all(json.as_bytes())?;
        match &self.source {
            Source::Local(source) => {
                let metadata = local_files::copy(source, path, &self.uploads.join(path))?;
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
            }
            Source::S3(bucket) => {
                let record = export_s3(bucket, &self.uploads, &attachment)?;
                serde_json::to_writer(&mut self.records, &record)?;
            }
        }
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

fn export_s3<'a>(
    bucket: &'a s3::Bucket,
    uploads: &Path,
    attachment: &'a Attachment,
) -> Result<S3Upload<'a>> {
    let path = &attachment.path_id;
    let realm_prefix = attachment.realm.to_string();
    if path.split_once('/').map(|(prefix, _)| prefix) != Some(realm_prefix.as_str()) {
        return Err(
            format!("S3 attachment path {path:?} does not belong to its organization").into(),
        );
    }
    let object = bucket
        .download(path, false, Some(uploads))?
        .ok_or_else(|| format!("S3 attachment {path:?} could not be found"))?;
    let size = object.len()?;
    let mut metadata: BTreeMap<_, _> = object.metadata().collect();
    let realm = metadata
        .remove("realm_id")
        .and_then(|value| value.parse::<i64>().ok());
    let owner = metadata
        .remove("user_profile_id")
        .and_then(|value| value.parse::<i64>().ok());
    if realm != Some(attachment.realm)
        || owner != Some(attachment.owner)
        || i64::try_from(size).ok() != Some(attachment.size)
    {
        return Err(format!("S3 object {path:?} does not match the attachment metadata").into());
    }
    let modified = object
        .headers
        .get("last-modified")
        .ok_or_else(|| format!("S3 object {path:?} is missing Last-Modified"))?;
    let modified = OffsetDateTime::from(httpdate::parse_http_date(modified)?);
    let modified = format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}+00:00",
        modified.year(),
        u8::from(modified.month()),
        modified.day(),
        modified.hour(),
        modified.minute(),
        modified.second(),
    );
    for reserved in [
        "path",
        "s3_path",
        "bucket",
        "size",
        "last_modified",
        "content_type",
        "md5",
    ] {
        metadata.remove(reserved);
    }
    let record = S3Upload {
        realm_id: attachment.realm,
        user_profile_id: attachment.owner,
        s3_path: path,
        path,
        bucket: &bucket.name,
        size,
        last_modified: modified,
        content_type: object.headers.get("content-type").cloned(),
        md5: object.headers.get("etag").cloned(),
        metadata: metadata
            .into_iter()
            .map(|(name, value)| (name.to_owned(), Value::from(value)))
            .collect(),
    };
    object.persist(&uploads.join(path))?;
    Ok(record)
}
