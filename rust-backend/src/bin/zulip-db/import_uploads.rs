use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::path::{Path, PathBuf};

use rand::distr::{Alphanumeric, SampleString};
use serde::Deserialize;
use serde_json::{Map, Value};
use tempfile::TempDir;

use super::{Result, archive, local_files, realm, table_export::read_query};

#[derive(Deserialize)]
struct UploadRecord {
    realm_id: i64,
    user_profile_id: i64,
    path: String,
    s3_path: String,
    size: u64,
}

pub(super) struct Uploads {
    pub(super) realm_id: i64,
    pub(super) rows: Vec<Map<String, Value>>,
    destination: PathBuf,
    staging: TempDir,
}

impl Uploads {
    pub(super) fn stage(
        database: &str,
        source: &Path,
        source_realm: i64,
        files: Option<&Path>,
    ) -> Result<Option<Self>> {
        let mut attachment: BTreeMap<String, Vec<Map<String, Value>>> =
            realm::read_json(&source.join("attachment.json"))?;
        let mut rows = attachment
            .remove("zerver_attachment")
            .ok_or("Missing attachment table")?;
        let source = source.join("uploads");
        let records: Vec<UploadRecord> = realm::read_json(&source.join("records.json"))?;
        if rows.is_empty() && records.is_empty() {
            return Ok(None);
        }
        let files = files.ok_or("Provide LOCAL_FILES_DIR to import attachment files")?;
        local_files::open_root(files)?;
        let files = files.canonicalize()?;
        let mut records_by_path = BTreeMap::new();
        for record in &records {
            if records_by_path
                .insert(record.s3_path.as_str(), record)
                .is_some()
            {
                return Err("Duplicate upload record in the archive".into());
            }
        }
        let source = local_files::open_root(&source)?;
        let realm_id: i64 = read_query(
            database.into(),
            b"SELECT nextval(pg_catalog.pg_get_serial_sequence('zulip.zerver_realm', 'id'));",
            &[],
            |reader| Ok(serde_json::from_reader(reader)?),
        )?;
        let staging = archive::private_directory(&files)?;
        let mut seen_ids = BTreeSet::new();
        let mut rng = rand::rng();
        for row in &mut rows {
            let id = row
                .get("id")
                .and_then(Value::as_u64)
                .filter(|id| *id > 0)
                .ok_or("Expected a positive attachment ID")?;
            if !seen_ids.insert(id) {
                return Err("Duplicate attachment ID in the archive".into());
            }
            let old_path = row
                .get("path_id")
                .and_then(Value::as_str)
                .ok_or("Missing attachment path")?;
            let record = records_by_path
                .remove(old_path)
                .ok_or("Missing upload record for attachment")?;
            if row.get("realm").and_then(Value::as_i64) != Some(source_realm)
                || record.realm_id != source_realm
                || row.get("owner").and_then(Value::as_i64) != Some(record.user_profile_id)
                || row.get("size").and_then(Value::as_u64) != Some(record.size)
            {
                return Err("Upload record does not match the attachment metadata".into());
            }
            if row
                .get("scheduled_messages")
                .and_then(Value::as_array)
                .is_some_and(|links| !links.is_empty())
            {
                return Err(
                    "Public imports support attachments linked to published messages".into(),
                );
            }
            let filename = storage_filename(old_path.rsplit('/').next().unwrap_or_default());
            let token = Alphanumeric.sample_string(&mut rng, 24);
            let relative = format!("import/{token}/{filename}");
            let metadata =
                local_files::copy(&source, &record.path, &staging.path().join(&relative))?;
            if metadata.len() != record.size {
                return Err("Attachment file size does not match its upload record".into());
            }
            row.insert("source_path_id".into(), old_path.to_owned().into());
            row.insert("path_id".into(), format!("{realm_id}/{relative}").into());
        }
        if !records_by_path.is_empty() {
            return Err("Archive contains upload records without attachments".into());
        }
        Ok(Some(Self {
            realm_id,
            rows,
            destination: files.join(realm_id.to_string()),
            staging,
        }))
    }

    pub(super) fn publish(&self) -> Result<()> {
        sync_directories(self.staging.path())?;
        archive::publish_directory(&self.staging, &self.destination)?;
        if let Err(error) = self.sync_parent() {
            self.remove()?;
            return Err(error.into());
        }
        Ok(())
    }

    pub(super) fn remove(&self) -> Result<()> {
        fs::remove_dir_all(&self.destination)?;
        self.sync_parent()?;
        Ok(())
    }

    pub(super) fn destination(&self) -> &Path {
        &self.destination
    }

    fn sync_parent(&self) -> std::io::Result<()> {
        File::open(self.destination.parent().expect("upload root has a parent"))?.sync_all()
    }
}

fn storage_filename(name: &str) -> String {
    let name: String = name
        .chars()
        .take(200)
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '-') {
                character
            } else {
                '_'
            }
        })
        .collect();
    if matches!(name.as_str(), "" | "." | "..") {
        "attachment".to_owned()
    } else if name.to_ascii_lowercase().ends_with(".info") {
        format!("{name}-file")
    } else {
        name
    }
}

fn sync_directories(directory: &Path) -> std::io::Result<()> {
    for entry in directory.read_dir()? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            sync_directories(&entry.path())?;
        }
    }
    File::open(directory)?.sync_all()
}
