use std::{
    ffi::OsString,
    io::{Read, Seek, Write},
};

use super::{Result, check_status, psql_command, table_export};

const SQL: &[u8] = include_bytes!("../../../sql/reconcile_subscriber_counts.sql");
const SCOPE: &[u8] =
    br"SELECT set_config('zulip.subscriber_count_realm', :'realm_id', false) AS realm,
    set_config('zulip.subscriber_count_since_hours', :'since_hours', false) AS since_hours
\gset
";
const REALM_BY_ID: &[u8] = b"SELECT id FROM zulip.zerver_realm WHERE id = :'realm'::integer;";
const REALM_BY_SUBDOMAIN: &[u8] = b"SELECT id FROM zulip.zerver_realm WHERE string_id = :'realm';";

pub(super) fn reconcile(database: &str, options: &[OsString]) -> Result<()> {
    let mut realm = None;
    let mut since_hours = 0i32;
    let mut args = options.iter();
    while let Some(argument) = args.next() {
        let option = argument
            .to_str()
            .ok_or("Expected a UTF-8 subscriber count option")?;
        let (option, value) = match option.split_once('=') {
            Some(pair) => pair,
            None => (
                option,
                args.next()
                    .and_then(|value| value.to_str())
                    .ok_or("Expected a value for the subscriber count option")?,
            ),
        };
        match option {
            "--realm" | "-r" => realm = Some(value),
            "--since" => since_hours = value.trim().parse()?,
            _ => return Err("Expected --realm or --since when updating subscriber counts".into()),
        }
    }
    let realm_id = match realm {
        Some(realm) => {
            let (query, selector) = match realm.trim().parse::<i32>() {
                Ok(id) => (REALM_BY_ID, id.to_string()),
                Err(_) => (REALM_BY_SUBDOMAIN, realm.to_owned()),
            };
            table_export::read_query(
                database.into(),
                query,
                &[format!("--set=realm={selector}")],
                |mut reader| {
                    let mut id = String::new();
                    reader.read_to_string(&mut id)?;
                    if id.is_empty() {
                        return Err("No matching organization".into());
                    }
                    Ok(id.trim().parse::<i32>()?.to_string())
                },
            )?
        }
        None => String::new(),
    };
    let mut input = tempfile::tempfile()?;
    input.write_all(SCOPE)?;
    input.write_all(SQL)?;
    input.write_all(b"\n\\gexec\n")?;
    input.rewind()?;
    let mut command = psql_command(database);
    let status = command
        .arg("--quiet")
        .arg(format!("--set=realm_id={realm_id}"))
        .arg(format!("--set=since_hours={since_hours}"))
        .stdin(input)
        .status()?;
    check_status(command.get_program(), status)
}
