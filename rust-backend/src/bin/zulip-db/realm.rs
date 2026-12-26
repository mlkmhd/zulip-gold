use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{self, BufReader};
use std::path::{Component, Path};
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize, de::IgnoredAny};
use sha2::{Digest, Sha256};

use super::{Result, archive, check_status, output_parent};

const REFERENCE_MIGRATIONS: &[u8] = include_bytes!("../../../sql/bootstrap_realm_migrations.json");

#[derive(Deserialize, Serialize)]
pub(super) struct MigrationStatus {
    zulip_version: String,
    migrations_by_app: BTreeMap<String, Vec<String>>,
}

#[derive(Deserialize)]
struct ReferenceMigrations {
    applied_ledger_sha256: [u8; 32],
    status: MigrationStatus,
}

#[derive(Deserialize)]
struct RealmData {
    import_source: String,
    zerver_realm: [Realm; 1],
    zerver_userprofile: Vec<IgnoredAny>,
    zerver_userprofile_mirrordummy: Vec<IgnoredAny>,
}

#[derive(Deserialize)]
struct Realm {
    id: i64,
}

#[derive(Deserialize)]
struct Attachments {
    zerver_attachment: Vec<Attachment>,
}

#[derive(Deserialize)]
struct Attachment {
    path_id: String,
}

#[derive(Deserialize)]
struct FileRecord {
    path: String,
    #[serde(rename = "file_name")]
    _file_name: Option<String>,
}

#[derive(Deserialize)]
struct MessageBatch {
    zerver_message: Vec<IgnoredAny>,
    zerver_usermessage: Vec<IgnoredAny>,
}

#[derive(Serialize)]
struct ExportReport {
    zulip_version: String,
    import_source: String,
    realm_id: i64,
    users: usize,
    attachments: usize,
    message_batches: usize,
    messages: usize,
    user_messages: usize,
}

pub(super) fn pack(directory: &Path, output: &Path) -> Result<()> {
    if output.symlink_metadata().is_ok() {
        return Err(format!("Archive already exists: {}", output.display()).into());
    }
    let directory = directory.canonicalize()?;
    if output_parent(output)
        .canonicalize()?
        .starts_with(&directory)
    {
        return Err("Place the archive outside the realm export directory".into());
    }
    let root = directory
        .file_name()
        .ok_or("Expected a named realm export directory")?;
    let (report, _) = inspect(&directory)?;
    archive::write(output, &[(&directory, Path::new(root))])?;
    print_report(&report)
}

pub(super) fn unpack(input: &Path, destination: &Path) -> Result<()> {
    let mut root: Option<OsString> = None;
    let report = archive::unpack(
        input,
        destination,
        |path, is_dir| {
            let path = archive::relative_path(path)?;
            let mut parts = path.components();
            let Some(Component::Normal(first)) = parts.next() else {
                if is_dir {
                    return Ok(path);
                }
                return Err("Realm archive requires a named export root".into());
            };
            let relative = parts.as_path();
            if relative.as_os_str().is_empty() && !is_dir {
                return Err("Realm archive requires a single top-level directory".into());
            }
            if root.get_or_insert_with(|| first.to_owned()) != first {
                return Err("Realm archive contains more than one top-level directory".into());
            }
            Ok(relative.to_path_buf())
        },
        |directory| inspect(directory).map(|(report, _)| report),
    )?;
    print_report(&report)
}

pub(super) fn check_import(directory: &Path, server: MigrationStatus) -> Result<()> {
    let (report, exported) = inspect(directory)?;
    check_migrations(&exported, &server)?;
    print_report(&report)
}

pub(super) fn read_status(path: &Path) -> Result<MigrationStatus> {
    read_json(path)
}

pub(super) fn export_migration_status(database: &str) -> Result<()> {
    serde_json::to_writer_pretty(io::stdout().lock(), &local_status(database)?)?;
    println!();
    Ok(())
}

pub(super) fn local_status(database: &str) -> Result<MigrationStatus> {
    let reference: ReferenceMigrations = serde_json::from_slice(REFERENCE_MIGRATIONS)?;
    let output = Command::new("psql")
        .args([
            "--no-password",
            "--no-psqlrc",
            "--tuples-only",
            "--no-align",
        ])
        .arg(format!("--dbname={database}"))
        .arg("--command")
        .arg(
            "SELECT COALESCE(json_agg(json_build_array(app, name)), '[]')
             FROM (SELECT DISTINCT app, name FROM zulip.django_migrations) AS ledger",
        )
        .stdin(Stdio::null())
        .stderr(Stdio::inherit())
        .output()?;
    check_status(OsStr::new("psql"), output.status)?;
    let mut ledger: Vec<(String, String)> = serde_json::from_slice(&output.stdout)?;
    ledger.sort_unstable();
    let digest = Sha256::digest(serde_json::to_vec(&ledger)?);
    if digest[..] != reference.applied_ledger_sha256 {
        return Err("The database migration ledger does not match the native release".into());
    }
    Ok(reference.status)
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    let metadata = path
        .symlink_metadata()
        .map_err(|error| format!("{}: {error}", path.display()))?;
    if !metadata.is_file() {
        return Err(format!("Expected a regular file: {}", path.display()).into());
    }
    serde_json::from_reader(BufReader::new(File::open(path)?))
        .map_err(|error| format!("{}: {error}", path.display()).into())
}

fn inspect(directory: &Path) -> Result<(ExportReport, MigrationStatus)> {
    let migration_status: MigrationStatus = read_json(&directory.join("migration_status.json"))?;
    if migration_status.zulip_version.is_empty() || migration_status.migrations_by_app.is_empty() {
        return Err("Realm export is missing its version or migration status".into());
    }
    let realm: RealmData = read_json(&directory.join("realm.json"))?;
    let attachments: Attachments = read_json(&directory.join("attachment.json"))?;
    for category in ["uploads", "avatars", "emoji", "realm_icons"] {
        let path = directory.join(category);
        match path.symlink_metadata() {
            Ok(metadata) if metadata.is_dir() => {
                let records: Vec<FileRecord> = read_json(&path.join("records.json"))?;
                for record in records {
                    check_file(&path, &record.path)?;
                }
            }
            // Older exports may omit these two directories.
            Err(error)
                if error.kind() == io::ErrorKind::NotFound
                    && matches!(category, "emoji" | "realm_icons") => {}
            Ok(_) => return Err(format!("Expected an export directory: {}", path.display()).into()),
            Err(error) => return Err(format!("{}: {error}", path.display()).into()),
        }
    }
    for attachment in &attachments.zerver_attachment {
        check_file(&directory.join("uploads"), &attachment.path_id)?;
    }

    let mut report = ExportReport {
        zulip_version: migration_status.zulip_version.clone(),
        import_source: realm.import_source,
        realm_id: realm.zerver_realm[0].id,
        users: realm.zerver_userprofile.len() + realm.zerver_userprofile_mirrordummy.len(),
        attachments: attachments.zerver_attachment.len(),
        message_batches: 0,
        messages: 0,
        user_messages: 0,
    };
    let mut batches = BTreeMap::new();
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let Some(suffix) = name.strip_prefix("messages-") else {
            continue;
        };
        if suffix.ends_with(".json.partial") {
            return Err(format!("Unfinished message batch: {name}").into());
        }
        let Some(number) = suffix.strip_suffix(".json") else {
            continue;
        };
        let id = number.parse::<usize>()?;
        if format!("{id:06}") != number {
            return Err(format!("Unexpected message batch name: {name}").into());
        }
        batches.insert(id, entry.path());
    }

    for (index, (id, path)) in batches.into_iter().enumerate() {
        if id != index + 1 {
            return Err(format!("Missing message batch messages-{:06}.json", index + 1).into());
        }
        let batch: MessageBatch = read_json(&path)?;
        report.message_batches += 1;
        report.messages += batch.zerver_message.len();
        report.user_messages += batch.zerver_usermessage.len();
    }
    Ok((report, migration_status))
}

fn check_file(directory: &Path, name: &str) -> Result<()> {
    let path = archive::relative_path(Path::new(name))?;
    let mut parts = path.components().peekable();
    if parts.peek().is_none() {
        return Err("Expected a nonempty export file path".into());
    }
    let mut resolved = directory.to_path_buf();
    while let Some(part) = parts.next() {
        resolved.push(part);
        let metadata = resolved
            .symlink_metadata()
            .map_err(|error| format!("Export file {}: {error}", resolved.display()))?;
        let valid = if parts.peek().is_some() {
            metadata.is_dir()
        } else {
            metadata.is_file()
        };
        if !valid {
            return Err(format!(
                "Expected an export file or directory: {}",
                resolved.display()
            )
            .into());
        }
    }
    Ok(())
}

fn check_migrations(exported: &MigrationStatus, server: &MigrationStatus) -> Result<()> {
    if server.zulip_version.is_empty() || server.migrations_by_app.is_empty() {
        return Err("Server migration status is missing its version or migrations".into());
    }
    let export_major = exported.zulip_version.split('.').next();
    let server_major = server.zulip_version.split('.').next();
    if export_major != server_major {
        return Err(format!(
            "Export was generated on a different Zulip major version (export: {}, server: {})",
            exported.zulip_version, server.zulip_version
        )
        .into());
    }
    let apps: BTreeSet<_> = exported
        .migrations_by_app
        .keys()
        .chain(server.migrations_by_app.keys())
        .collect();
    let mut mismatches = Vec::new();
    for app in apps {
        let export_rows = exported.migrations_by_app.get(app);
        let server_rows = server.migrations_by_app.get(app);
        if matches!(app.as_str(), "zilencer" | "corporate")
            && (export_rows.is_none() || server_rows.is_none())
        {
            continue;
        }
        match (export_rows, server_rows) {
            (Some(export), Some(local)) if !export.is_empty() && !local.is_empty() => {
                let export_rows: BTreeSet<_> = export.iter().collect();
                let server_rows: BTreeSet<_> = local.iter().collect();
                if export_rows != server_rows {
                    mismatches.push(app.as_str());
                }
            }
            (_, Some(_)) if export_rows.is_none_or(Vec::is_empty) => {
                eprintln!("Warning: export does not list migrations for {app}")
            }
            _ => eprintln!("Warning: server does not list migrations for {app}"),
        }
    }
    if !mismatches.is_empty() {
        return Err(format!("Database formats differ for: {}", mismatches.join(", ")).into());
    }
    Ok(())
}

fn print_report(report: &ExportReport) -> Result<()> {
    serde_json::to_writer(io::stdout().lock(), report)?;
    println!();
    Ok(())
}
