use std::{
    collections::{BTreeMap, HashSet},
    env,
    fs::File,
    io::{self, Read, Write},
    path::Path,
};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use url::{Host, Url};

use super::{Result, table_export};

#[derive(Default)]
pub(super) struct Capabilities {
    pub user_creation: bool,
    pub user_lifecycle: bool,
    pub group_writes: bool,
    pub user_name_notifications: bool,
    pub user_role_changes: bool,
    pub user_email_changes: bool,
    pub custom_profile_fields: Option<Vec<[String; 2]>>,
}

pub(super) fn export_read_policy(
    database: &str,
    base_origin: &str,
    realm: &str,
    client_name: &str,
    name_formatted: bool,
    capabilities: Capabilities,
    token_path: &Path,
) -> Result<()> {
    let base = Url::parse(base_origin)?;
    if base.scheme() != "https" || base.origin().ascii_serialization() != base_origin {
        return Err("Expected the canonical HTTPS origin of the native installation".into());
    }

    let system_realm =
        env::var("ZULIP_SYSTEM_BOT_REALM").unwrap_or_else(|_| "zulipinternal".into());
    if (!realm.is_empty() && !matches!(base.host(), Some(Host::Domain(_))))
        || realm == system_realm
        || realm.len() > 40
        || realm.starts_with('-')
        || realm.ends_with('-')
        || !realm
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
    {
        return Err("Expected a valid organization subdomain".into());
    }
    if client_name.is_empty()
        || client_name.len() > 255
        || client_name.chars().any(char::is_control)
    {
        return Err("Expected a printable SCIM client name".into());
    }

    let mut fields = BTreeMap::new();
    let mut field_order = Vec::new();
    let mut attributes = HashSet::from(
        [
            "schemas",
            "id",
            "username",
            "name",
            "displayname",
            "active",
            "role",
            "meta",
        ]
        .map(str::to_owned),
    );
    if let Some(mapping) = capabilities.custom_profile_fields {
        if mapping.is_empty() {
            return Err("Expected at least one SCIM custom profile field".into());
        }
        for [field, attribute] in mapping {
            let field = field.to_lowercase().replace(' ', "_");
            if field.is_empty()
                || attribute.is_empty()
                || !attributes.insert(attribute.to_lowercase())
                || fields.insert(field, attribute.clone()).is_some()
            {
                return Err(
                    "Expected distinct SCIM custom profile fields and attribute names".into(),
                );
            }
            field_order.push(attribute);
        }
    }

    let mut token = String::new();
    let length = if token_path == Path::new("-") {
        io::stdin().lock().take(4097).read_to_string(&mut token)?
    } else {
        File::open(token_path)?
            .take(4097)
            .read_to_string(&mut token)?
    };
    let token = token.trim_end_matches(['\r', '\n']);
    if length > 4096
        || token.is_empty()
        || token.trim() != token
        || !token
            .bytes()
            .all(|byte| byte.is_ascii_graphic() || byte == b' ')
    {
        return Err("Expected an ASCII SCIM bearer token".into());
    }
    let mut digest = Sha256::new();
    digest.update(b"Bearer ");
    digest.update(token.as_bytes());
    let authorization_digest: [u8; 32] = digest.finalize().into();

    let organization: Option<Value> = table_export::read_query(
        database.into(),
        b"SELECT coalesce((SELECT json_build_object('id', id, 'uuid', uuid)
            FROM zulip.zerver_realm WHERE string_id=:'realm' AND NOT deactivated), 'null'::json);",
        &[format!("--set=realm={realm}")],
        |reader| Ok(serde_json::from_reader(reader)?),
    )?;
    let organization = organization.ok_or("An active SCIM organization is required")?;
    let origin = if realm.is_empty() {
        base_origin.to_owned()
    } else {
        format!(
            "https://{realm}.{}",
            base_origin.trim_start_matches("https://")
        )
    };
    let mut stdout = io::stdout().lock();
    serde_json::to_writer(
        &mut stdout,
        &json!({
            "origin": origin,
            "realm_id": organization["id"],
            "realm_uuid": organization["uuid"],
            "realm_subdomain": realm,
            "client_name": client_name,
            "authorization_digest": authorization_digest,
            "name_formatted": name_formatted,
            "group_writes": capabilities.group_writes,
            "name_notification_bot": capabilities.user_name_notifications.then_some("notification-bot@zulip.com"),
            "user_role_changes": capabilities.user_role_changes,
            "role_notification_bot": capabilities.user_role_changes.then_some("notification-bot@zulip.com"),
            "user_email_changes": capabilities.user_email_changes,
            "user_email_avatar": capabilities.user_email_changes.then(|| json!({
                "kind": "default", "url": "/static/images/default-avatar.png",
            })),
            "custom_profile_fields": fields,
            "custom_profile_field_order": (!field_order.is_empty()).then_some(field_order),
            "custom_profile_notification_bot": (!fields.is_empty()).then_some("notification-bot@zulip.com"),
            "user_creation": capabilities.user_creation,
            "user_reactivation": capabilities.user_lifecycle,
            "user_deactivation": capabilities.user_lifecycle.then(|| json!({"session_cache_key_prefix": null})),
        }),
    )?;
    writeln!(stdout)?;
    Ok(())
}
