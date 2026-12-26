use std::collections::BTreeMap;
use std::env;
use std::io::Write;

use rand::distr::{Alphanumeric, SampleString};
use serde_json::{Map, Value};

use super::{BOOTSTRAP_SQL, CHECK_EMPTY_DATABASE_SQL, Result, run_sql};

const SYSTEM_REALM_TEMPLATE: &[u8] = include_bytes!("../../../sql/system_realm_template.json");
const SYSTEM_REALM_SQL: &[u8] = include_bytes!("../../../sql/initialize_system_realm.sql");

pub(super) type Template = BTreeMap<String, Vec<Map<String, Value>>>;

pub(super) fn server(database: &str) -> Result<()> {
    let rows = system_realm_rows()?;
    run_sql(
        database,
        &[
            CHECK_EMPTY_DATABASE_SQL,
            BOOTSTRAP_SQL,
            &rows,
            SYSTEM_REALM_SQL,
        ],
    )
}

fn system_realm_rows() -> Result<Vec<u8>> {
    let mut tables: Template = serde_json::from_slice(SYSTEM_REALM_TEMPLATE)?;
    let system_realm =
        env::var("ZULIP_SYSTEM_BOT_REALM").unwrap_or_else(|_| "zulipinternal".into());
    if system_realm.is_empty()
        || system_realm.len() > 40
        || system_realm.starts_with('-')
        || system_realm.ends_with('-')
        || !system_realm
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
    {
        return Err("ZULIP_SYSTEM_BOT_REALM must be a lowercase subdomain".into());
    }

    let mut rng = rand::rng();
    let realm = tables
        .get_mut("zerver_realm")
        .and_then(|rows| rows.first_mut())
        .ok_or("Missing system realm template")?;
    realm.insert("string_id".into(), system_realm.into());
    realm.insert(
        "uuid_owner_secret".into(),
        format!("zuliprealm_{}", Alphanumeric.sample_string(&mut rng, 32)).into(),
    );
    for bot in tables
        .get_mut("zerver_userprofile")
        .ok_or("Missing system bot template")?
    {
        bot.insert(
            "api_key".into(),
            Alphanumeric.sample_string(&mut rng, 32).into(),
        );
        bot.insert(
            "password".into(),
            format!("!{}", Alphanumeric.sample_string(&mut rng, 40)).into(),
        );
    }

    encode_template(tables)
}

pub(super) fn encode_template(tables: Template) -> Result<Vec<u8>> {
    // COPY keeps generated credentials out of process arguments and SQL text.
    let mut copy = b"\nCREATE TEMP TABLE zulip_realm_template (name text PRIMARY KEY, records jsonb NOT NULL) ON COMMIT DROP;\nCOPY pg_temp.zulip_realm_template (name, records) FROM STDIN;\n".to_vec();
    for (table, rows) in tables {
        let json = serde_json::to_string(&rows)?.replace('\\', "\\\\");
        writeln!(copy, "{table}\t{json}")?;
    }
    copy.extend_from_slice(b"\\.\n");
    Ok(copy)
}
