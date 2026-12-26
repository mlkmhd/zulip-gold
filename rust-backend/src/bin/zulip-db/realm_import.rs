use std::collections::BTreeMap;
use std::io::{BufWriter, Seek, Write};
use std::path::Path;
use std::{env, ffi::OsStr};

use serde_json::{Map, Value};

use super::{
    Result, check_status, import_directory::ImportDirectory, import_media::Media,
    import_uploads::Uploads, realm, run_sql_file,
};

const IMPORT_SQL: &[u8] = include_bytes!("../../../sql/import_public_realm.sql");
const UNAVAILABLE_TABLES: &[&str] = &[
    "zerver_alertword",
    "zerver_botconfigdata",
    "zerver_botstoragedata",
    "zerver_externalauthid",
    "zerver_huddle",
    "zerver_muteduser",
    "zerver_navigationview",
    "zerver_onboardingstep",
    "zerver_savedsnippet",
    "zerver_scheduledmessage",
    "zerver_service",
    "zerver_useractivity",
    "zerver_useractivityinterval",
    "zerver_userstatus",
    "zerver_usertopic",
];

pub(super) fn import(
    database: &str,
    subdomain: &str,
    directory: &Path,
    files: Option<&Path>,
    avatar_destination: Option<(&Path, &Path)>,
) -> Result<()> {
    if subdomain.len() < 3
        || subdomain.len() > 40
        || subdomain.starts_with('-')
        || subdomain.ends_with('-')
        || !subdomain
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
    {
        return Err(
            "Expected a lowercase destination organization subdomain of 3 to 40 characters".into(),
        );
    }
    let report = realm::validate_import(directory, realm::local_status(database)?)?;
    if report.import_source != "zulip" {
        return Err("Expected a Zulip organization archive".into());
    }
    let data = read_realm_tables(directory)?;
    let mut realm_id = None;
    let uploads = Uploads::stage(database, directory, report.realm_id, files, &mut realm_id)?;
    let media = Media::stage(
        database,
        directory,
        &data,
        report.realm_id,
        &mut realm_id,
        avatar_destination,
    )?;

    let mut sql = tempfile::tempfile()?;
    {
        let mut writer = BufWriter::new(&mut sql);
        writer.write_all(
            b"\\set VERBOSITY terse
CREATE TEMP TABLE zulip_import_settings (name text PRIMARY KEY, value text NOT NULL) ON COMMIT DROP;
COPY pg_temp.zulip_import_settings FROM STDIN;
",
        )?;
        write_copy_line(&mut writer, "subdomain", subdomain)?;
        let system_realm =
            env::var("ZULIP_SYSTEM_BOT_REALM").unwrap_or_else(|_| "zulipinternal".into());
        write_copy_line(&mut writer, "system_realm", &system_realm)?;
        if let Some(realm_id) = realm_id {
            write_copy_line(&mut writer, "reserved_realm_id", &realm_id.to_string())?;
        }
        writer.write_all(
            b"\\.
CREATE TEMP TABLE zulip_import_avatar_ids (old_id bigint PRIMARY KEY, new_id bigint NOT NULL) ON COMMIT DROP;
COPY pg_temp.zulip_import_avatar_ids FROM STDIN;
",
        )?;
        if let Some(media) = &media {
            for (old, new) in &media.user_ids {
                writeln!(writer, "{old}\t{new}")?;
            }
        }
        writer.write_all(
            b"\\.
CREATE TEMP TABLE zulip_import_rows (name text NOT NULL, data jsonb NOT NULL) ON COMMIT DROP;
COPY pg_temp.zulip_import_rows FROM STDIN;
",
        )?;
        for (table, rows) in data {
            let Value::Array(rows) = rows else {
                return Err(format!("Expected {table} records").into());
            };
            for row in rows {
                write_copy_line(&mut writer, &table, &serde_json::to_string(&row)?)?;
            }
        }
        copy_tables(&mut writer, &directory.join("analytics.json"))?;
        if let Some(uploads) = &uploads {
            for row in &uploads.rows {
                write_copy_line(
                    &mut writer,
                    "zerver_attachment",
                    &serde_json::to_string(row)?,
                )?;
            }
        }
        for number in 1..=report.message_batches {
            copy_tables(
                &mut writer,
                &directory.join(format!("messages-{number:06}.json")),
            )?;
        }
        writer.write_all(b"\\.\n")?;
        writer.write_all(IMPORT_SQL)?;
        writer.flush()?;
    }
    sql.rewind()?;
    let mut published = Vec::new();
    for storage in uploads
        .iter()
        .map(|uploads| &uploads.storage)
        .chain(media.iter().map(|media| &media.storage))
    {
        if let Err(error) = storage.publish() {
            remove_published(&published)?;
            return Err(error);
        }
        published.push(storage);
    }
    // psql returns 3 for a script error with ON_ERROR_STOP. The transaction
    // is rolled back in that case. Preserve files if a connection failure
    // leaves the commit result unknown.
    let status = run_sql_file(database, sql);
    if !published.is_empty() {
        match &status {
            Ok(status) if status.success() => {}
            Ok(status) if status.code() == Some(3) => remove_published(&published)?,
            _ => {
                return Err(format!(
                    "Import outcome could not be verified. Files are held in {}",
                    published
                        .iter()
                        .map(|storage| storage.destination().display().to_string())
                        .collect::<Vec<_>>()
                        .join(", ")
                )
                .into());
            }
        }
    }
    check_status(OsStr::new("psql"), status?)
}

fn remove_published(directories: &[&ImportDirectory]) -> Result<()> {
    let errors: Vec<_> = directories
        .iter()
        .filter_map(|directory| {
            directory
                .remove()
                .err()
                .map(|error| format!("{}: {error}", directory.destination().display()))
        })
        .collect();
    if !errors.is_empty() {
        return Err(format!(
            "Could not remove rejected import files: {}",
            errors.join(", ")
        )
        .into());
    }
    Ok(())
}

fn read_realm_tables(directory: &Path) -> Result<Map<String, Value>> {
    let mut data: Map<String, Value> = realm::read_json(&directory.join("realm.json"))?;
    data.remove("import_source");
    for table in UNAVAILABLE_TABLES {
        if let Some(value) = data.remove(*table)
            && value.as_array().is_none_or(|rows| !rows.is_empty())
        {
            return Err(format!("Import of nonempty {table} is unavailable").into());
        }
    }
    let Some(Value::Array(dummies)) = data.remove("zerver_userprofile_mirrordummy") else {
        return Err("Expected mirror dummy profile records".into());
    };
    data.get_mut("zerver_userprofile")
        .and_then(Value::as_array_mut)
        .ok_or("Expected user profile records")?
        .extend(dummies);
    Ok(data)
}

fn copy_tables(writer: &mut impl Write, path: &Path) -> Result<()> {
    let tables: BTreeMap<String, Vec<Map<String, Value>>> = realm::read_json(path)?;
    for (table, rows) in tables {
        for row in rows {
            write_copy_line(writer, &table, &serde_json::to_string(&row)?)?;
        }
    }
    Ok(())
}

fn write_copy_line(writer: &mut impl Write, name: &str, data: &str) -> Result<()> {
    fn escape(value: &str) -> String {
        value
            .replace('\\', "\\\\")
            .replace('\t', "\\t")
            .replace('\n', "\\n")
            .replace('\r', "\\r")
    }
    writeln!(writer, "{}\t{}", escape(name), escape(data))?;
    Ok(())
}
