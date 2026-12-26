use std::env;
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use _zulip_backend::{
    account_identity::{standard_domain, standard_email},
    password_verification::encode_current,
};
use rand::distr::{Alphanumeric, SampleString};
use serde_json::{Map, Value};

use super::{
    Result,
    initialize::{Template, encode_template},
    run_sql,
};

const REALM_TEMPLATE: &[u8] = include_bytes!("../../../sql/first_realm_template.json");
const CREATE_SQL: &[u8] = include_bytes!("../../../sql/create_first_realm.sql");

pub(super) fn create(
    database: &str,
    host: &str,
    realm_name: &str,
    owner_email: &str,
    owner_name: &str,
    password_file: &Path,
) -> Result<()> {
    let host = host.to_ascii_lowercase();
    if host.len() > 200 || !standard_domain(&host) {
        return Err("Expected the installation hostname without a port".into());
    }
    let realm_name = checked_name(realm_name, 40)?;
    let owner_name = checked_name(owner_name, 100)?;
    let suffix_is_user_id = owner_name.rsplit_once('|').is_some_and(|(_, suffix)| {
        !suffix.is_empty() && suffix.bytes().all(|c| c.is_ascii_digit())
    });
    if owner_name.contains(['*', '`', '\\', '>', '"', '@']) || suffix_is_user_id {
        return Err("Invalid characters or user-ID suffix in owner name".into());
    }
    if owner_email.len() > 254 || !standard_email(owner_email) {
        return Err("Expected a valid owner email address".into());
    }
    let (local, domain) = owner_email
        .split_once('@')
        .expect("validated email contains @");
    let delivery_email = format!("{local}@{}", domain.to_ascii_lowercase());
    let password = read_password(password_file)?;
    let mut rng = rand::rng();
    let salt = Alphanumeric.sample_string(&mut rng, 22);
    let hash = encode_current(password.trim(), salt.as_bytes())
        .ok_or("Could not encode owner password")?;
    let system_realm =
        env::var("ZULIP_SYSTEM_BOT_REALM").unwrap_or_else(|_| "zulipinternal".into());

    let mut tables: Template = serde_json::from_slice(REALM_TEMPLATE)?;
    let realm = template_row(&mut tables, "zerver_realm")?;
    realm.insert("name".into(), realm_name.into());
    realm.insert("system_subdomain".into(), system_realm.into());
    let realm_key = Alphanumeric.sample_string(&mut rng, 32);
    realm.insert(
        "uuid_owner_secret".into(),
        format!("zuliprealm_{realm_key}").into(),
    );

    let owner = template_row(&mut tables, "zerver_userprofile")?;
    owner.insert("full_name".into(), owner_name.into());
    owner.insert("delivery_email".into(), delivery_email.into());
    owner.insert("display_domain".into(), host.into());
    owner.insert(
        "api_key".into(),
        Alphanumeric.sample_string(&mut rng, 32).into(),
    );
    owner.insert("password".into(), hash.into());
    run_sql(database, &[&encode_template(tables)?, CREATE_SQL])
}

fn checked_name(name: &str, max_length: usize) -> Result<&str> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > max_length || name.chars().any(char::is_control) {
        return Err(format!("Expected a nonempty name of up to {max_length} characters").into());
    }
    Ok(name)
}

fn read_password(path: &Path) -> Result<String> {
    let mut password = String::new();
    let read = if path == Path::new("-") {
        io::stdin()
            .lock()
            .take(4097)
            .read_to_string(&mut password)?
    } else {
        File::open(path)?.take(4097).read_to_string(&mut password)?
    };
    if read > 4096 || !(8..=100).contains(&password.trim().chars().count()) {
        return Err("Expected an owner password of 8 to 100 characters".into());
    }
    Ok(password)
}

fn template_row<'a>(tables: &'a mut Template, name: &str) -> Result<&'a mut Map<String, Value>> {
    tables
        .get_mut(name)
        .and_then(|rows| rows.first_mut())
        .ok_or_else(|| format!("Missing first organization template for {name}").into())
}
