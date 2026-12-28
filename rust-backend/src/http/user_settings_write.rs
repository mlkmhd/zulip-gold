use std::{fs, io, net::SocketAddr, path::Path};

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio_postgres::{Error, Transaction};

use crate::{memcached, user_profile_cache};

use super::form::Form;

const BOOLEAN_FIELDS: &[&str] = &[
    "automatically_follow_topics_where_mentioned",
    "display_emoji_reaction_users",
    "enable_desktop_notifications",
    "enable_followed_topic_audible_notifications",
    "enable_followed_topic_desktop_notifications",
    "enable_followed_topic_email_notifications",
    "enable_followed_topic_push_notifications",
    "enable_followed_topic_wildcard_mentions_notify",
    "enable_login_emails",
    "enable_marketing_emails",
    "enable_offline_email_notifications",
    "enable_offline_push_notifications",
    "enable_online_push_notifications",
    "enable_sounds",
    "enable_stream_audible_notifications",
    "enable_stream_desktop_notifications",
    "enable_stream_email_notifications",
    "enable_stream_push_notifications",
    "enter_sends",
    "fluid_layout_width",
    "high_contrast_mode",
    "hide_ai_features",
    "left_side_userlist",
    "message_content_in_email_notifications",
    "pm_content_in_desktop_notifications",
    "receives_typing_notifications",
    "send_private_typing_notifications",
    "send_read_receipts",
    "send_stream_typing_notifications",
    "starred_message_counts",
    "translate_emoticons",
    "twenty_four_hour_time",
    "web_escape_navigates_to_home_view",
    "web_inbox_show_channel_folders",
    "web_left_sidebar_show_channel_folders",
    "web_left_sidebar_unreads_count_summary",
    "web_navigate_to_sent_message",
    "web_suggest_update_timezone",
    "wildcard_mentions_notify",
];

const DELEGATED_FIELDS: &[&str] = &[
    "allow_private_data_export",
    "automatically_follow_topics_policy",
    "automatically_unmute_topics_in_muted_streams_policy",
    "demote_inactive_streams",
    "desktop_icon_count_display",
    "email",
    "email_address_visibility",
    "email_notifications_batching_period_seconds",
    "emojiset",
    "enable_digest_emails",
    "enable_drafts_synchronization",
    "full_name",
    "notification_sound",
    "presence_enabled",
    "realm_name_in_email_notifications_policy",
    "resolved_topic_notice_auto_read_policy",
    "target_users",
    "timezone",
    "user_list_style",
    "web_animate_image_previews",
    "web_channel_default_view",
    "web_font_size_px",
    "web_home_view",
    "web_line_height_percent",
    "web_mark_read_on_scroll_policy",
    "web_stream_unreads_count_display_policy",
];

#[derive(Clone, Copy)]
pub(super) enum Target {
    General,
    Display,
    Version,
}

enum Setting {
    Boolean(bool),
    SmallInteger(i16),
    Text(String),
}

pub(super) struct Command {
    change: Option<Change>,
    changed: &'static str,
    unchanged: &'static str,
}

impl Command {
    pub fn from_form(form: &Form) -> Option<Self> {
        let (field, value, changed, unchanged) = match form.value("command")? {
            "/ping" => {
                return Some(Self {
                    change: None,
                    changed: "",
                    unchanged: "",
                });
            }
            "/dark" => (
                "color_scheme",
                Setting::SmallInteger(2),
                "Changed to dark theme! To revert dark theme, type `/light`.",
                "You are still in dark theme.",
            ),
            "/light" => (
                "color_scheme",
                Setting::SmallInteger(3),
                "Changed to light theme! To revert light theme, type `/dark`.",
                "You are still in light theme.",
            ),
            "/fluid-width" => (
                "fluid_layout_width",
                Setting::Boolean(true),
                "Changed to fluid-width mode! To revert fluid-width mode, type `/fixed-width`.",
                "You are still in fluid width mode.",
            ),
            "/fixed-width" => (
                "fluid_layout_width",
                Setting::Boolean(false),
                "Changed to fixed-width mode! To revert fixed-width mode, type `/fluid-width`.",
                "You are still in fixed width mode.",
            ),
            _ => return None,
        };
        Some(Self {
            change: Some(Change {
                target: Target::General,
                values: vec![(field, value)],
                audit_unchanged: false,
            }),
            changed,
            unchanged,
        })
    }

    pub fn change(&self) -> Option<&Change> {
        self.change.as_ref()
    }

    pub fn message(&self, changed: bool) -> &'static str {
        if changed {
            self.changed
        } else {
            self.unchanged
        }
    }
}

pub(super) fn command_fallback(browser: bool) -> Response {
    let location = if browser {
        "@zulip_django_zcommand_web"
    } else {
        "@zulip_django_zcommand_api"
    };
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", location)],
    )
        .into_response()
}

pub(super) struct Change {
    target: Target,
    values: Vec<(&'static str, Setting)>,
    audit_unchanged: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    address: SocketAddr,
    key_prefixes: Vec<String>,
}

pub(super) struct UserCache {
    pub(super) keys: Vec<String>,
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let location = if browser {
        "@zulip_django_user_settings_web"
    } else {
        "@zulip_django_user_settings_api"
    };
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", location)],
    )
        .into_response()
}

impl Change {
    pub fn from_form(
        form: &Form,
        target: Target,
        support_languages: bool,
        support_passwords: bool,
    ) -> Option<Self> {
        let mut values = Vec::new();
        match target {
            Target::General => {
                if DELEGATED_FIELDS
                    .iter()
                    .any(|field| form.value(field).is_some())
                    || !support_passwords
                        && ["old_password", "new_password"]
                            .iter()
                            .any(|field| form.value(field).is_some())
                {
                    return None;
                }
                for &field in BOOLEAN_FIELDS {
                    if let Some(value) = form.json_bool(field).ok()? {
                        values.push((field, Setting::Boolean(value)));
                    }
                }
                if let Some(value) = form.value("default_language") {
                    if !support_languages {
                        return None;
                    }
                    values.push(("default_language", Setting::Text(value.to_owned())));
                }
                if let Some(value) = form.value("color_scheme") {
                    let color = serde_json::from_str::<i16>(value).ok()?;
                    if !(1..=3).contains(&color) {
                        return None;
                    }
                    values.push(("color_scheme", Setting::SmallInteger(color)));
                }
            }
            Target::Display => {
                for (field, allowed) in [
                    (
                        "web_calendar",
                        &["auto", "gregory", "persian", "islamic-civil", "hebrew"][..],
                    ),
                    (
                        "web_font",
                        &[
                            "auto", "default", "vazir", "sahel", "samim", "yekan", "nazanin",
                        ][..],
                    ),
                ] {
                    if let Some(value) = form.value(field) {
                        if !allowed.contains(&value) {
                            return None;
                        }
                        values.push((field, Setting::Text(value.to_owned())));
                    }
                }
                if let Some(value) = form.json_bool("web_left_sidebar_show_avatars").ok()? {
                    values.push(("web_left_sidebar_show_avatars", Setting::Boolean(value)));
                }
            }
            Target::Version => {
                let version = form.value("version")?;
                if !matches!(version, "classic" | "modern") {
                    return None;
                }
                values.push(("web_ui_version", Setting::Text(version.to_owned())));
            }
        }
        Some(Self {
            target,
            values,
            audit_unchanged: false,
        })
    }

    pub fn activity_name(&self) -> &'static str {
        match self.target {
            Target::General => "json_change_settings",
            Target::Display => "update_web_display_preferences",
            Target::Version => "update_web_ui_version",
        }
    }

    pub fn processed(&self, form: &Form) -> Vec<&'static str> {
        let fields = match self.target {
            Target::General => BOOLEAN_FIELDS,
            Target::Display => &["web_calendar", "web_font", "web_left_sidebar_show_avatars"],
            Target::Version => &["version"],
        };
        let mut processed = fields.to_vec();
        processed.extend(
            self.setting_names()
                .filter(|name| matches!(*name, "default_language" | "color_scheme")),
        );
        if form.has_query_client() {
            processed.push("client");
        }
        processed
    }

    pub fn email_opt_out(field: &'static str) -> Self {
        Self {
            target: Target::General,
            values: vec![(field, Setting::Boolean(false))],
            audit_unchanged: true,
        }
    }

    pub fn is_general(&self) -> bool {
        matches!(self.target, Target::General)
    }

    pub fn setting_names(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.values.iter().map(|(field, _)| *field)
    }

    pub fn default_language(&self) -> Option<&str> {
        self.values
            .iter()
            .find_map(|(name, value)| match (*name, value) {
                ("default_language", Setting::Text(language)) => Some(language.as_str()),
                _ => None,
            })
    }

    pub async fn update(
        &self,
        transaction: &Transaction<'_>,
        user: i32,
        realm: i32,
        field: &'static str,
    ) -> Result<Option<Value>, Error> {
        let Some((_, value)) = self.values.iter().find(|(name, _)| *name == field) else {
            return Ok(None);
        };
        let query = format!(
            "SELECT to_jsonb({field})::text FROM zulip.zerver_userprofile
             WHERE id = $1 AND realm_id = $2 AND is_active FOR NO KEY UPDATE",
        );
        let previous = transaction.query_one(&query, &[&user, &realm]).await?;
        let previous: Value =
            serde_json::from_str(previous.try_get(0)?).expect("database formatted JSON value");
        let result = match value {
            Setting::Boolean(value) => json!(value),
            Setting::SmallInteger(value) => json!(value),
            Setting::Text(value) => json!(value),
        };
        if self.is_general() && !self.audit_unchanged && result == previous {
            return Ok(None);
        }
        let query = format!("UPDATE zulip.zerver_userprofile SET {field} = $1 WHERE id = $2");
        match value {
            Setting::Boolean(value) => transaction.execute(&query, &[value, &user]).await?,
            Setting::SmallInteger(value) => transaction.execute(&query, &[value, &user]).await?,
            Setting::Text(value) => transaction.execute(&query, &[value, &user]).await?,
        };
        if !self.is_general() {
            return Ok(None);
        }
        let audit = json!({"property": field, "1": previous, "2": result});
        transaction.execute(
            "INSERT INTO zulip.zerver_realmauditlog (
                 realm_id, event_type, event_time, acting_user_id, modified_user_id, extra_data, backfilled
             ) VALUES ($1, 132, clock_timestamp(), $2, $2, CAST($3 AS text)::jsonb, false)",
            &[&realm, &user, &audit.to_string()],
        ).await?;
        Ok(Some(
            json!({"type": "user_settings", "op": "update", "property": field, "value": result}),
        ))
    }
}

impl UserCache {
    pub async fn prepare(
        transaction: &Transaction<'_>,
        user: i32,
        realm: i32,
        full: bool,
    ) -> Result<Option<Self>, Error> {
        let Some(row) = transaction
            .query_opt(
                "SELECT email, delivery_email, api_key FROM zulip.zerver_userprofile
             WHERE id = $1 AND realm_id = $2 AND is_active AND NOT is_bot FOR NO KEY UPDATE",
                &[&user, &realm],
            )
            .await?
        else {
            return Ok(None);
        };
        let mut keys = Self::profile_keys(
            user,
            realm,
            row.try_get("email")?,
            row.try_get("delivery_email")?,
            row.try_get("api_key")?,
        );
        if full {
            keys.extend([
                format!("realm_user_dicts:{realm}"),
                format!("active_user_ids:{realm}"),
                format!("active_non_guest_user_ids:{realm}"),
                format!("active_guest_user_ids:{realm}"),
                format!("single_user_display_recipient:{user}"),
            ]);
            for row in transaction
                .query(
                    "SELECT recipient_id FROM zulip.zerver_subscription WHERE user_profile_id = $1",
                    &[&user],
                )
                .await?
            {
                let recipient: i32 = row.try_get(0)?;
                keys.push(format!("display_recipient_dict:{recipient}"));
            }
        }
        Ok(Some(Self { keys }))
    }

    pub fn from_keys(keys: Vec<String>) -> Self {
        Self { keys }
    }

    pub fn profile_keys(
        user: i32,
        realm: i32,
        email: &str,
        delivery_email: &str,
        api_key: &str,
    ) -> Vec<String> {
        user_profile_cache::profile_keys(user, realm, email, delivery_email, api_key)
    }

    pub fn for_key_rotation(
        user: i32,
        realm: i32,
        email: &str,
        delivery_email: &str,
        old: &str,
        new: &str,
        is_bot: bool,
    ) -> Self {
        let mut keys = Self::profile_keys(user, realm, email, delivery_email, old);
        keys.push(format!("user_profile_by_api_key:{new}"));
        if is_bot {
            keys.push(format!("bot_dicts_in_realm:{realm}"));
        }
        Self { keys }
    }

    pub fn namespaced_keys(&self, prefixes: &[String]) -> Vec<String> {
        prefixes
            .iter()
            .flat_map(|prefix| {
                self.keys
                    .iter()
                    .map(move |suffix| format!("{prefix}{suffix}"))
            })
            .collect()
    }

    pub async fn invalidate(&self, path: &Path) -> io::Result<()> {
        let path = path.to_owned();
        let cache = Self {
            keys: self.keys.clone(),
        };
        tokio::task::spawn_blocking(move || {
            let manifest: Manifest = serde_json::from_slice(&fs::read(path)?)?;
            if manifest.key_prefixes.is_empty()
                || manifest.key_prefixes.iter().any(String::is_empty)
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Missing user cache prefixes",
                ));
            }
            let keys = cache.namespaced_keys(&manifest.key_prefixes);
            memcached::delete_keys(manifest.address, &keys)
        })
        .await?
    }
}
