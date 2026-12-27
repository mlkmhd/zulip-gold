//! Initial personal and organization-default settings for authenticated clients.

use serde_json::{Value, json};
use tokio_postgres::Client;

use super::super::{own_profile_presentation::TimezoneAliases, realm_user_defaults_write};
use super::ApiError;

// These are published preferences outside the organization-default write API.
const ADDITIONAL_FIELDS: &[&str] = &[
    "allow_private_data_export",
    "default_language",
    "enable_login_emails",
    "enable_marketing_emails",
];

const PERSONAL: &str = "
    SELECT (SELECT jsonb_object_agg(key, value) FROM jsonb_each(to_jsonb(profile))
            WHERE key = ANY($3::text[]))::text AS settings, profile.timezone
    FROM zulip.zerver_userprofile AS profile
    WHERE profile.id = $1 AND profile.realm_id = $2 AND profile.is_active";

const DEFAULTS: &str = "
    SELECT (SELECT jsonb_object_agg(key, value) FROM jsonb_each(to_jsonb(defaults))
            WHERE key = ANY($2::text[]))::text AS settings
    FROM zulip.zerver_realmuserdefault AS defaults WHERE realm_id = $1";

fn fields() -> Vec<&'static str> {
    realm_user_defaults_write::writable_fields()
        .chain(ADDITIONAL_FIELDS.iter().copied())
        .collect()
}

fn format_settings(value: &str) -> Result<Value, ApiError> {
    let mut settings: Value =
        serde_json::from_str(value).map_err(ApiError::database_unavailable)?;
    let read_policy = match settings["resolved_topic_notice_auto_read_policy"].as_i64() {
        Some(1) => "always",
        Some(2) => "except_followed",
        Some(3) => "never",
        _ => return Err(ApiError::DatabaseUnavailable),
    };
    settings["resolved_topic_notice_auto_read_policy"] = read_policy.into();
    settings["emojiset_choices"] = json!([
        {"key": "google", "text": "Google"},
        {"key": "twitter", "text": "Twitter"},
        {"key": "text", "text": "Plain text"},
    ]);
    settings["available_notification_sounds"] = json!(NOTIFICATION_SOUND_NAMES);
    Ok(settings)
}

pub(super) async fn personal(
    database: &Client,
    user: i32,
    realm: i32,
    timezone_aliases: &TimezoneAliases,
) -> Result<Value, ApiError> {
    let row = database
        .query_opt(PERSONAL, &[&user, &realm, &fields()])
        .await?
        .ok_or(ApiError::MissingAuthentication)?;
    let mut settings = format_settings(row.try_get("settings")?)?;
    settings["timezone"] = timezone_aliases.canonical(row.try_get("timezone")?).into();
    Ok(settings)
}

pub(super) async fn defaults(database: &Client, realm: i32) -> Result<Value, ApiError> {
    let row = database.query_one(DEFAULTS, &[&realm, &fields()]).await?;
    format_settings(row.try_get("settings")?)
}

// Catalog keys from static/audio/notification_sounds.
const NOTIFICATION_SOUND_NAMES: &[&str] = &[
    "ascend",
    "beep_boop",
    "bink",
    "bright",
    "brlip",
    "chime",
    "deep tom",
    "ding",
    "double tap",
    "down",
    "dry bongos",
    "dutdut",
    "fast ascend",
    "flute",
    "friendly",
    "kick roll",
    "loud tintong",
    "metallic snare",
    "pan",
    "shaker",
    "simple",
    "stairs",
    "subtle",
    "swish",
    "tintong",
    "up",
    "wood block",
    "zaping",
    "zing",
    "zulip",
];
