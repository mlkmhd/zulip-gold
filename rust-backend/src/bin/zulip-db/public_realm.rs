use std::collections::BTreeMap;
use std::env;
use std::fmt;
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;

use serde::{
    Deserialize, Deserializer, Serialize,
    de::{IgnoredAny, SeqAccess, Visitor},
};

use super::{
    Result, analytics, archive, attachments,
    export_snapshot::{Scope, Snapshot},
    messages, output_parent, realm, realm_accounts, realm_media, realm_settings,
    table_export::export_table_file,
};

const HISTORY_SQL: &[u8] = concat!(
    include_str!("../../../sql/export_public_message_scope.sql"),
    include_str!("../../../sql/export_public_history.sql"),
)
.as_bytes();
const HISTORY_TABLES: &[&str] = &[
    "zerver_onboardingusermessage",
    "zerver_realmauditlog",
    "zerver_realmexport",
    "zerver_userpresence",
];
const PRIVATE_HISTORY_SQL: &[u8] = concat!(
    include_str!("../../../sql/export_consent_scope.sql"),
    include_str!("../../../sql/export_private_message_scope.sql"),
    include_str!("../../../sql/export_public_history.sql"),
)
.as_bytes();
const PRIVATE_STATE_SQL: &[u8] = concat!(
    include_str!("../../../sql/export_consent_scope.sql"),
    include_str!("../../../sql/export_private_message_scope.sql"),
    include_str!("../../../sql/export_private_realm_state.sql"),
)
.as_bytes();
const MEDIA_DIRS: &[&str] = &["avatars", "emoji", "realm_icons", "uploads"];
// The importer expects these keys even when public exports withhold the data.
const EMPTY_TABLES: &[&str] = &[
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

pub(super) fn export(
    database: &str,
    subdomain: &str,
    scope: Scope,
    uploads: attachments::Location<'_>,
    avatars: realm_media::Location<'_>,
    salt: &Path,
    output: &Path,
) -> Result<()> {
    if output.symlink_metadata().is_ok() {
        return Err(format!("Archive already exists: {}", output.display()).into());
    }
    let staging = archive::private_directory(output_parent(output))?;
    let directory = staging.path().join("realm-export");
    let settings = staging.path().join("settings.json");
    let accounts = staging.path().join("accounts.json");
    let history = staging.path().join("history.json");
    let private_state = staging.path().join("private-state.json");
    let media = staging.path().join("media");

    let snapshot = Snapshot::new(database)?;
    let database = snapshot.database();
    let status = realm::local_status_in(database)?;
    let private = !matches!(scope, Scope::Public);
    messages::export_with_options(
        database,
        subdomain,
        scope,
        Some(uploads),
        private,
        &directory,
    )?;
    realm_settings::export_scoped(database, subdomain, scope, &settings)?;
    realm_accounts::export_scoped(database, subdomain, scope, &accounts)?;
    analytics::export(database, subdomain, &directory.join("analytics.json"))?;
    let system_realm =
        env::var("ZULIP_SYSTEM_BOT_REALM").unwrap_or_else(|_| "zulipinternal".into());
    let variables = [
        format!("--set=system_bot_realm={system_realm}"),
        format!("--set=export_scope={}", scope.setting()),
        format!("--set=include_scheduled={private}"),
    ];
    export_table_file(
        database,
        subdomain,
        &history,
        if private {
            PRIVATE_HISTORY_SQL
        } else {
            HISTORY_SQL
        },
        &variables,
        HISTORY_TABLES,
    )?;
    if private {
        let names: Vec<_> = EMPTY_TABLES
            .iter()
            .copied()
            .filter(|name| *name != "zerver_huddle")
            .collect();
        export_table_file(
            database,
            subdomain,
            &private_state,
            PRIVATE_STATE_SQL,
            &variables,
            &names,
        )?;
    }
    realm_media::export_from(database, subdomain, avatars, salt, &media)?;
    drop(snapshot);

    for category in ["avatars", "emoji", "realm_icons"] {
        fs::rename(media.join(category), directory.join(category))?;
    }
    let metadata = directory.join("message-metadata.json");
    let mut fragments = vec![settings.as_path(), &accounts, &metadata, &history];
    if private {
        fragments.push(&private_state);
    }
    write_realm(
        &directory,
        &fragments,
        if private { &[] } else { EMPTY_TABLES },
    )?;
    fs::remove_file(metadata)?;
    write_json(&directory.join("migration_status.json"), &status)?;
    write_stats(&directory)?;
    realm::pack(&directory, output)
}

fn write_realm(directory: &Path, fragments: &[&Path], empty_tables: &[&str]) -> Result<()> {
    let mut output = BufWriter::new(File::create_new(directory.join("realm.json"))?);
    output.write_all(br#"{"import_source":"zulip""#)?;
    for name in empty_tables {
        write!(output, ",\"{name}\":[]")?;
    }
    // TableArrays generates compact objects with disjoint keys. Copy their
    // contents so the combined export does not retain large arrays in memory.
    for path in fragments {
        let mut fragment = BufReader::new(File::open(path)?);
        let mut opening = [0; 1];
        fragment.read_exact(&mut opening)?;
        let end = fragment.seek(SeekFrom::End(-2))?;
        let mut closing = [0; 2];
        fragment.read_exact(&mut closing)?;
        if opening != *b"{" || closing != *b"}\n" || end <= 1 {
            return Err(format!("Invalid export fragment: {}", path.display()).into());
        }
        fragment.seek(SeekFrom::Start(1))?;
        output.write_all(b",")?;
        io::copy(&mut fragment.take(end - 1), &mut output)?;
    }
    output.write_all(b"}\n")?;
    output.flush()?;
    Ok(())
}

#[derive(Serialize)]
#[serde(untagged)]
enum Stat {
    Records(Count),
    Tables(BTreeMap<String, Count>),
}

#[derive(Serialize)]
struct Count(usize);

impl<'de> Deserialize<'de> for Count {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        struct CountVisitor;

        impl<'de> Visitor<'de> for CountVisitor {
            type Value = Count;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("an export record array or import source string")
            }

            fn visit_seq<A: SeqAccess<'de>>(
                self,
                mut records: A,
            ) -> std::result::Result<Count, A::Error> {
                let mut count = 0;
                while records.next_element::<IgnoredAny>()?.is_some() {
                    count += 1;
                }
                Ok(Count(count))
            }

            fn visit_str<E: serde::de::Error>(self, value: &str) -> std::result::Result<Count, E> {
                Ok(Count(value.chars().count()))
            }
        }

        deserializer.deserialize_any(CountVisitor)
    }
}

fn write_stats(directory: &Path) -> Result<()> {
    let mut stats = BTreeMap::new();
    for entry in directory.read_dir()? {
        let path = entry?.path();
        let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) else {
            continue;
        };
        if matches!(stem, "analytics" | "attachment" | "realm") || stem.starts_with("messages-") {
            stats.insert(stem.to_owned(), Stat::Tables(realm::read_json(&path)?));
        }
    }
    for category in MEDIA_DIRS {
        let records = realm::read_json(&directory.join(category).join("records.json"))?;
        stats.insert(format!("{category}_records"), Stat::Records(records));
    }
    write_json(&directory.join("stats.json"), &stats)
}

fn write_json(path: &Path, data: &impl Serialize) -> Result<()> {
    let mut file = BufWriter::new(File::create_new(path)?);
    serde_json::to_writer_pretty(&mut file, data)?;
    file.write_all(b"\n")?;
    file.flush()?;
    Ok(())
}
