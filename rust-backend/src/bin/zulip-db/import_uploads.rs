use std::collections::{BTreeMap, BTreeSet};
use std::{fs::File, path::Path};

use _zulip_backend::local_image_resize;

use rand::distr::{Alphanumeric, SampleString};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::{Result, import_directory::ImportDirectory, local_files, realm, reserve_realm_id};

#[derive(Deserialize)]
struct UploadRecord {
    realm_id: i64,
    user_profile_id: i64,
    path: String,
    s3_path: String,
    size: u64,
}

pub(super) struct Uploads {
    pub(super) rows: Vec<Map<String, Value>>,
    pub(super) images: Vec<(String, Value)>,
    pub(super) storage: ImportDirectory,
}

impl Uploads {
    pub(super) fn stage(
        database: &str,
        source: &Path,
        source_realm: i64,
        files: Option<&Path>,
        realm_id: &mut Option<i32>,
        allow_private: bool,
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
        let realm_id = reserve_realm_id(database, realm_id)?;
        let storage = ImportDirectory::new(files, realm_id)?;
        let mut seen_ids = BTreeSet::new();
        let mut images = Vec::new();
        let mut rng = rand::rng();
        for row in &mut rows {
            let id = row
                .get("id")
                .and_then(Value::as_i64)
                .filter(|id| *id >= 0)
                .ok_or("Expected a nonnegative attachment ID")?;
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
            if !allow_private
                && row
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
            let staged_file = storage.path().join(&relative);
            let metadata = local_files::copy(&source, &record.path, &staged_file)?;
            if metadata.len() != record.size {
                return Err("Attachment file size does not match its upload record".into());
            }
            let new_path = format!("{realm_id}/{relative}");
            if let Some(content_type) = row["content_type"]
                .as_str()
                .filter(|value| value.starts_with("image/"))
                && let Some(([width, height], frames)) =
                    local_image_resize::archive_attachment_metadata(
                        &File::open(staged_file)?,
                        content_type,
                    )
            {
                images.push((
                    new_path.clone(),
                    json!({"width": width, "height": height, "frames": frames}),
                ));
            }
            row.insert("source_path_id".into(), old_path.to_owned().into());
            row.insert("path_id".into(), new_path.into());
        }
        if !records_by_path.is_empty() {
            return Err("Archive contains upload records without attachments".into());
        }
        Ok(Some(Self {
            rows,
            images,
            storage,
        }))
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
