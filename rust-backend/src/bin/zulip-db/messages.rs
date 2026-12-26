use super::{
    Result, archive, attachments,
    export_snapshot::{ExportDatabase, Scope},
    output_parent,
    table_export::{TableArrays, read_realm_query},
};
use std::env;
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufWriter, Write};
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::Path;

const EXPORT_SQL: &[u8] = concat!(
    include_str!("../../../sql/export_public_message_scope.sql"),
    include_str!("../../../sql/export_public_messages.sql"),
)
.as_bytes();
const PRIVATE_EXPORT_SQL: &[u8] = concat!(
    include_str!("../../../sql/export_consent_scope.sql"),
    include_str!("../../../sql/export_private_message_scope.sql"),
    include_str!("../../../sql/export_private_message_content.sql"),
    include_str!("../../../sql/export_public_messages.sql"),
)
.as_bytes();
const METADATA_TABLES: &[&str] = &["zerver_client", "zerver_reaction", "zerver_submessage"];

pub(super) fn export(
    database: ExportDatabase<'_>,
    subdomain: &str,
    uploads: Option<attachments::Location<'_>>,
    destination: &Path,
) -> Result<()> {
    export_scoped(database, subdomain, Scope::Public, uploads, destination)
}

pub(super) fn export_scoped(
    database: ExportDatabase<'_>,
    subdomain: &str,
    scope: Scope,
    uploads: Option<attachments::Location<'_>>,
    destination: &Path,
) -> Result<()> {
    export_with_options(database, subdomain, scope, uploads, false, destination)
}

pub(super) fn export_with_options(
    database: ExportDatabase<'_>,
    subdomain: &str,
    scope: Scope,
    uploads: Option<attachments::Location<'_>>,
    include_scheduled: bool,
    destination: &Path,
) -> Result<()> {
    if destination.symlink_metadata().is_ok() {
        return Err(format!("Destination already exists: {}", destination.display()).into());
    }
    let staging = archive::private_directory(output_parent(destination))?;
    let system_realm =
        env::var("ZULIP_SYSTEM_BOT_REALM").unwrap_or_else(|_| "zulipinternal".into());
    let sql = match scope {
        Scope::Public => EXPORT_SQL,
        Scope::Consent | Scope::Full => PRIVATE_EXPORT_SQL,
    };
    read_realm_query(
        database,
        subdomain,
        sql,
        &[
            format!("--set=system_bot_realm={system_realm}"),
            format!("--set=include_content={}", uploads.is_some()),
            format!("--set=include_scheduled={include_scheduled}"),
            format!("--set=export_scope={}", scope.setting()),
        ],
        |reader| write_content(reader, staging.path(), uploads),
    )?;
    archive::publish_directory(&staging, destination)
}

fn write_content(
    reader: impl BufRead,
    directory: &Path,
    location: Option<attachments::Location<'_>>,
) -> Result<()> {
    let mut uploads = location
        .map(|source| attachments::Export::new(source, directory))
        .transpose()?;
    let mut metadata = if uploads.is_some() {
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(directory.join("message-metadata.json"))?;
        Some(TableArrays::new(BufWriter::new(file), METADATA_TABLES)?)
    } else {
        None
    };
    let mut batch = None::<Batch>;
    for line in reader.lines() {
        let line = line?;
        let (number, record) = line
            .split_once('\t')
            .ok_or("Missing message batch number")?;
        let (kind, json) = record
            .split_once('\t')
            .ok_or("Missing message record type")?;
        if number.is_empty() {
            if kind == "attachment" {
                uploads
                    .as_mut()
                    .ok_or("Unexpected attachment result")?
                    .write(json)?;
            } else {
                metadata
                    .as_mut()
                    .ok_or("Unexpected message metadata")?
                    .write(kind, json)?;
            }
            continue;
        }
        let number = number.parse::<u64>()?;
        if batch.as_ref().map(|batch| batch.number) != Some(number) {
            let previous = if let Some(batch) = batch.take() {
                let previous = batch.number;
                batch.finish()?;
                previous
            } else {
                0
            };
            if number != previous + 1 || kind != "message" {
                return Err("Invalid message batch sequence".into());
            }
            batch = Some(Batch::new(directory, number)?);
        }
        batch
            .as_mut()
            .expect("message batch is open")
            .write(kind, json)?;
    }
    if let Some(batch) = batch {
        batch.finish()?;
    }
    if let Some(uploads) = uploads {
        uploads.finish()?;
    }
    if let Some(metadata) = metadata {
        metadata.finish()?.get_ref().sync_all()?;
    }
    Ok(())
}

struct Batch {
    number: u64,
    file: BufWriter<File>,
    writing_flags: bool,
    has_record: bool,
}

impl Batch {
    fn new(directory: &Path, number: u64) -> Result<Self> {
        let mut file = BufWriter::new(
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(directory.join(format!("messages-{number:06}.json")))?,
        );
        file.write_all(b"{\"zerver_message\":[")?;
        Ok(Self {
            number,
            file,
            writing_flags: false,
            has_record: false,
        })
    }

    fn write(&mut self, kind: &str, json: &str) -> Result<()> {
        match kind {
            "message" if !self.writing_flags => {}
            "usermessage" => self.start_flags()?,
            _ => return Err("Unexpected message record type".into()),
        }
        if self.has_record {
            self.file.write_all(b",")?;
        }
        self.file.write_all(json.as_bytes())?;
        self.has_record = true;
        Ok(())
    }

    fn start_flags(&mut self) -> Result<()> {
        if !self.writing_flags {
            self.file.write_all(b"],\"zerver_usermessage\":[")?;
            self.writing_flags = true;
            self.has_record = false;
        }
        Ok(())
    }

    fn finish(mut self) -> Result<()> {
        self.start_flags()?;
        self.file.write_all(b"]}\n")?;
        self.file.flush()?;
        self.file.get_ref().sync_all()?;
        Ok(())
    }
}
