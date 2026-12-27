use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use tokio_postgres::{Client, Error, Transaction};

use super::form::Form;

pub(super) const PATH: &str = "/api/v1/realm/user_settings_defaults";
pub(super) const SESSION_PATH: &str = "/json/realm/user_settings_defaults";
const AUDIT_EVENT: i16 = 216;

#[derive(Clone, Copy)]
enum Kind {
    Bool,
    Int(i64, i64),
    Choice(&'static [&'static str]),
    Resolved,
}

// Apply changes in the order used by Django's endpoint.
const FIELDS: &[(&str, Kind)] = &[
    ("automatically_follow_topics_policy", Kind::Int(1, 4)),
    ("automatically_follow_topics_where_mentioned", Kind::Bool),
    (
        "automatically_unmute_topics_in_muted_streams_policy",
        Kind::Int(1, 4),
    ),
    ("color_scheme", Kind::Int(1, 3)),
    ("demote_inactive_streams", Kind::Int(1, 3)),
    ("desktop_icon_count_display", Kind::Int(1, 4)),
    ("display_emoji_reaction_users", Kind::Bool),
    ("email_address_visibility", Kind::Int(1, 5)),
    (
        "email_notifications_batching_period_seconds",
        Kind::Int(1, 604_800),
    ),
    ("emojiset", Kind::Choice(&["google", "twitter", "text"])),
    ("enable_desktop_notifications", Kind::Bool),
    ("enable_digest_emails", Kind::Bool),
    ("enable_drafts_synchronization", Kind::Bool),
    ("enable_followed_topic_audible_notifications", Kind::Bool),
    ("enable_followed_topic_desktop_notifications", Kind::Bool),
    ("enable_followed_topic_email_notifications", Kind::Bool),
    ("enable_followed_topic_push_notifications", Kind::Bool),
    ("enable_followed_topic_wildcard_mentions_notify", Kind::Bool),
    ("enable_offline_email_notifications", Kind::Bool),
    ("enable_offline_push_notifications", Kind::Bool),
    ("enable_online_push_notifications", Kind::Bool),
    ("enable_sounds", Kind::Bool),
    ("enable_stream_audible_notifications", Kind::Bool),
    ("enable_stream_desktop_notifications", Kind::Bool),
    ("enable_stream_email_notifications", Kind::Bool),
    ("enable_stream_push_notifications", Kind::Bool),
    ("enter_sends", Kind::Bool),
    ("fluid_layout_width", Kind::Bool),
    ("hide_ai_features", Kind::Bool),
    ("high_contrast_mode", Kind::Bool),
    ("left_side_userlist", Kind::Bool),
    ("message_content_in_email_notifications", Kind::Bool),
    ("notification_sound", Kind::Choice(&["none"])),
    ("pm_content_in_desktop_notifications", Kind::Bool),
    ("presence_enabled", Kind::Bool),
    ("realm_name_in_email_notifications_policy", Kind::Int(1, 3)),
    ("receives_typing_notifications", Kind::Bool),
    ("resolved_topic_notice_auto_read_policy", Kind::Resolved),
    ("send_private_typing_notifications", Kind::Bool),
    ("send_read_receipts", Kind::Bool),
    ("send_stream_typing_notifications", Kind::Bool),
    ("starred_message_counts", Kind::Bool),
    ("translate_emoticons", Kind::Bool),
    ("twenty_four_hour_time", Kind::Bool),
    ("user_list_style", Kind::Int(1, 3)),
    (
        "web_animate_image_previews",
        Kind::Choice(&["always", "on_hover", "never"]),
    ),
    ("web_channel_default_view", Kind::Int(1, 4)),
    ("web_escape_navigates_to_home_view", Kind::Bool),
    ("web_font_size_px", Kind::Int(0, i16::MAX as i64)),
    (
        "web_home_view",
        Kind::Choice(&["recent", "inbox", "all_messages"]),
    ),
    ("web_inbox_show_channel_folders", Kind::Bool),
    ("web_left_sidebar_show_channel_folders", Kind::Bool),
    ("web_left_sidebar_unreads_count_summary", Kind::Bool),
    ("web_line_height_percent", Kind::Int(0, i16::MAX as i64)),
    ("web_mark_read_on_scroll_policy", Kind::Int(1, 3)),
    ("web_navigate_to_sent_message", Kind::Bool),
    ("web_stream_unreads_count_display_policy", Kind::Int(1, 3)),
    ("web_suggest_update_timezone", Kind::Bool),
    ("wildcard_mentions_notify", Kind::Bool),
];

pub(super) fn writable_fields() -> impl Iterator<Item = &'static str> {
    FIELDS.iter().map(|(field, _)| *field)
}

pub(super) struct Change {
    pub settings: Vec<Setting>,
}

pub(super) struct Setting {
    pub field: &'static str,
    value: Value,
    event_value: Value,
}

impl Change {
    pub fn from_form(form: &Form) -> Option<Self> {
        if form.value("method").is_some() {
            return None;
        }
        let mut settings = Vec::new();
        for &(field, kind) in FIELDS {
            let Some(raw) = form.value(field) else {
                continue;
            };
            let (value, event_value) = match kind {
                Kind::Bool => {
                    let value = form.json_bool(field).ok()??;
                    (json!(value), json!(value))
                }
                Kind::Int(min, max) => {
                    let value = serde_json::from_str::<i64>(raw).ok()?;
                    if !(min..=max).contains(&value) {
                        return None;
                    }
                    (json!(value), json!(value))
                }
                Kind::Choice(choices) => {
                    if !choices.contains(&raw) {
                        return None;
                    }
                    (json!(raw), json!(raw))
                }
                Kind::Resolved => {
                    let value = match raw {
                        "always" => 1,
                        "except_followed" => 2,
                        "never" => 3,
                        _ => return None,
                    };
                    (json!(value), json!(raw))
                }
            };
            settings.push(Setting {
                field,
                value,
                event_value,
            });
        }
        Some(Self { settings })
    }

    pub fn processed(&self) -> impl Iterator<Item = &'static str> + '_ {
        std::iter::once("client").chain(self.settings.iter().map(|setting| setting.field))
    }
}

pub(super) async fn eligible(database: &Client, actor: i32, realm: i32) -> Result<bool, Error> {
    database
        .query_one(
            "SELECT EXISTS (SELECT 1 FROM zulip.zerver_userprofile u
            JOIN zulip.zerver_realm r ON r.id = u.realm_id
            JOIN zulip.zerver_realmuserdefault settings ON settings.realm_id = r.id
            WHERE u.id = $1 AND r.id = $2 AND u.is_active AND NOT r.deactivated
              AND u.role IN (100, 200))",
            &[&actor, &realm],
        )
        .await?
        .try_get(0)
}

impl Setting {
    pub async fn apply(
        &self,
        tx: &Transaction<'_>,
        actor: i32,
        realm: i32,
    ) -> Result<Option<Value>, Error> {
        // Field names come from FIELDS. PostgreSQL converts JSON to the actual column type.
        let value = self.value.to_string();
        let row = tx
            .query_one(
                &format!(
                    "SELECT to_jsonb({field})::text, to_jsonb({field}) = $2::text::jsonb
                      FROM zulip.zerver_realmuserdefault WHERE realm_id=$1 FOR UPDATE",
                    field = self.field
                ),
                &[&realm, &value],
            )
            .await?;
        let old: String = row.try_get(0)?;
        let unchanged: bool = row.try_get(1)?;
        // The Django view compares the stored integer with the Enum before converting it.
        if unchanged && self.event_value == self.value {
            return Ok(None);
        }
        tx.execute(
            &format!("UPDATE zulip.zerver_realmuserdefault SET {field} = (
                    jsonb_populate_record(NULL::zulip.zerver_realmuserdefault, jsonb_build_object('{field}', $2::text::jsonb))
                 ).{field} WHERE realm_id = $1", field = self.field),
            &[&realm, &value],
        ).await?;
        tx.execute(
            "INSERT INTO zulip.zerver_realmauditlog(realm_id, event_type, event_time, acting_user_id, backfilled, extra_data)
             VALUES ($1, $2, clock_timestamp(), $3, false,
                     jsonb_build_object('property', $4::text, '1', $5::text::jsonb, '2', $6::text::jsonb))",
            &[&realm, &AUDIT_EVENT, &actor, &self.field, &old, &value],
        ).await?;
        Ok(Some(json!({
            "type": "realm_user_settings_defaults", "op": "update", "property": self.field,
            "value": self.event_value,
        })))
    }
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let location = if browser {
        "@zulip_django_realm_user_defaults_web"
    } else {
        "@zulip_django_realm_user_defaults_api"
    };
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", location)],
    )
        .into_response()
}
