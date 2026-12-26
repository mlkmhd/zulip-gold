use std::collections::BTreeMap;
use std::env;
use std::fs::{self, File};
use std::io::{BufRead, BufWriter, Read, Write};
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{
    Result, archive, export_snapshot::ExportDatabase, local_files, output_parent,
    table_export::read_realm_query,
};

const EXPORT_SQL: &[u8] = include_bytes!("../../../sql/export_realm_media.sql");
const MAX_SALT_BYTES: u64 = 4096;

#[derive(Deserialize)]
struct Avatar {
    realm_id: i32,
    user_profile_id: i32,
    avatar_version: i16,
}

#[derive(Deserialize)]
struct Emoji {
    realm_id: i32,
    author: i32,
    file_name: Option<String>,
    name: String,
    deactivated: bool,
}

pub(super) fn export(
    database: ExportDatabase<'_>,
    subdomain: &str,
    source: &Path,
    salt_file: &Path,
    destination: &Path,
) -> Result<()> {
    if destination.symlink_metadata().is_ok() {
        return Err(format!("Destination already exists: {}", destination.display()).into());
    }
    let source = local_files::open_root(source)?;
    let salt = read_salt(salt_file)?;
    let staging = archive::private_directory(output_parent(destination))?;
    let system_realm =
        env::var("ZULIP_SYSTEM_BOT_REALM").unwrap_or_else(|_| "zulipinternal".into());
    read_realm_query(
        database,
        subdomain,
        EXPORT_SQL,
        &[format!("--set=system_bot_realm={system_realm}")],
        |reader| write_media(reader, &source, &salt, staging.path()),
    )?;
    archive::publish_directory(&staging, destination)
}

pub(super) fn read_salt(path: &Path) -> Result<String> {
    let mut salt = String::new();
    File::open(path)?
        .take(MAX_SALT_BYTES + 1)
        .read_to_string(&mut salt)?;
    if salt.is_empty() || salt.len() as u64 > MAX_SALT_BYTES {
        return Err("Expected a nonempty avatar salt of at most 4096 bytes".into());
    }
    Ok(salt)
}

fn write_media(reader: impl BufRead, source: &File, salt: &str, directory: &Path) -> Result<()> {
    let mut avatars = BTreeMap::new();
    let mut icons = Records::new(directory, "realm_icons")?;
    let mut emoji = Records::new(directory, "emoji")?;
    let mut realm_id = None::<i32>;
    for line in reader.lines() {
        let line = line?;
        let (kind, body) = line
            .strip_prefix('\t')
            .and_then(|row| row.split_once('\t'))
            .ok_or("Invalid media result from PostgreSQL")?;
        match kind {
            "avatar" => {
                let avatar: Avatar = serde_json::from_str(body)?;
                let path = _zulip_backend::avatar_storage::base_path(
                    avatar.user_profile_id,
                    avatar.avatar_version,
                    avatar.realm_id,
                    salt,
                );
                avatars.insert(path, avatar);
            }
            "emoji" => export_emoji(source, &mut emoji, serde_json::from_str(body)?)?,
            "icons" => realm_id = Some(body.parse()?),
            _ => return Err("Unexpected media record from PostgreSQL".into()),
        }
    }
    let realm_id = realm_id.ok_or("Missing organization media directory")?;
    let mut avatar_records = Records::new(directory, "avatars")?;
    export_avatars(source, &mut avatar_records, &avatars, realm_id)?;
    export_icons(source, &mut icons, realm_id)?;
    avatar_records.finish()?;
    emoji.finish()?;
    icons.finish()
}

fn export_avatars(
    source: &File,
    records: &mut Records,
    avatars: &BTreeMap<String, Avatar>,
    realm_id: i32,
) -> Result<()> {
    if avatars.is_empty() {
        return Ok(());
    }
    let realm = realm_id.to_string();
    for name in local_files::list_files(source, &realm)? {
        let Some((hash, _)) = name.split_once('.') else {
            continue;
        };
        let Some(avatar) = avatars.get(&format!("{realm}/{hash}")) else {
            continue;
        };
        let path = format!("{realm}/{name}");
        let metadata = local_files::copy(source, &path, &records.directory.join(&path))?;
        records.write(&json!({
            "realm_id": realm_id,
            "user_profile_id": avatar.user_profile_id,
            "avatar_version": avatar.avatar_version,
            "path": path,
            "s3_path": path,
            "size": metadata.len(),
            "last_modified": metadata.mtime() as f64 + metadata.mtime_nsec() as f64 / 1e9,
            "content_type": null,
        }))?;
    }
    Ok(())
}

fn export_emoji(source: &File, records: &mut Records, emoji: Emoji) -> Result<()> {
    let Some(file_name) = emoji.file_name else {
        if emoji.deactivated {
            return Ok(());
        }
        return Err(format!("Active emoji {:?} has no filename", emoji.name).into());
    };
    local_files::check_component(&file_name)?;
    let path = format!("{}/emoji/images/{file_name}", emoji.realm_id);
    let original = format!("{path}.original");
    for path in [path, original] {
        local_files::copy(source, &path, &records.directory.join(&path))?;
        records.write(&json!({
            "realm_id": emoji.realm_id,
            "author": emoji.author,
            "path": path,
            "s3_path": path,
            "file_name": file_name,
            "name": emoji.name,
            "deactivated": emoji.deactivated,
        }))?;
    }
    Ok(())
}

fn export_icons(source: &File, records: &mut Records, realm_id: i32) -> Result<()> {
    let prefix = format!("{realm_id}/realm");
    for name in local_files::list_files(source, &prefix)? {
        let path = format!("{realm_id}/{name}");
        local_files::copy(
            source,
            &format!("{prefix}/{name}"),
            &records.directory.join(&path),
        )?;
        records.write(&json!({"realm_id": realm_id, "path": path, "s3_path": path}))?;
    }
    Ok(())
}

struct Records {
    directory: PathBuf,
    output: BufWriter<File>,
    has_record: bool,
}

impl Records {
    fn new(root: &Path, category: &str) -> Result<Self> {
        let directory = root.join(category);
        fs::create_dir(&directory)?;
        let mut output = BufWriter::new(local_files::new_file(&directory.join("records.json"))?);
        output.write_all(b"[")?;
        Ok(Self {
            directory,
            output,
            has_record: false,
        })
    }

    fn write(&mut self, record: &impl Serialize) -> Result<()> {
        if self.has_record {
            self.output.write_all(b",")?;
        }
        serde_json::to_writer(&mut self.output, record)?;
        self.has_record = true;
        Ok(())
    }

    fn finish(mut self) -> Result<()> {
        self.output.write_all(b"]\n")?;
        self.output.flush()?;
        self.output.get_ref().sync_all()?;
        Ok(())
    }
}
