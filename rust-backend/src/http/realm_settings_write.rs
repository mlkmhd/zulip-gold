use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::{Map, Value, json};
use tokio_postgres::Transaction;

use super::{
    api_key_write::CacheManifest, form::Form, full_member_maintenance, realm_write::RealmWrite,
    user_settings_write::UserCache, video_call_create,
};

pub(super) const PATH: &str = "/api/v1/realm";
pub(super) const SESSION_PATH: &str = "/json/realm";
// Django walks the endpoint parameters in definition order. Use this order for audits and events.
#[derive(Clone, Copy)]
enum Kind {
    Bool,
    Text(usize),
    Avatar,
    SmallInt(&'static [i16]),
    NonNegativeInt,
    VideoProvider,
}

const SETTINGS: &[(&str, Kind)] = &[
    ("allow_message_editing", Kind::Bool),
    ("avatar_changes_disabled", Kind::Bool),
    ("default_avatar_source", Kind::Avatar),
    ("default_code_block_language", Kind::Text(usize::MAX)),
    ("digest_emails_enabled", Kind::Bool),
    ("digest_weekday", Kind::SmallInt(&[0, 1, 2, 3, 4, 5, 6])),
    ("disallow_disposable_email_addresses", Kind::Bool),
    ("email_changes_disabled", Kind::Bool),
    ("emails_restricted_to_domains", Kind::Bool),
    ("enable_guest_user_dm_warning", Kind::Bool),
    ("enable_guest_user_indicator", Kind::Bool),
    ("enable_read_receipts", Kind::Bool),
    ("enable_reaction_notifications", Kind::Bool),
    ("enable_spectator_access", Kind::Bool),
    ("expire_saved_messages", Kind::Bool),
    ("gif_rating_policy", Kind::SmallInt(&[0, 1, 2, 3, 4])),
    ("media_preview_size", Kind::SmallInt(&[100, 150, 200])),
    ("inline_image_preview", Kind::Bool),
    ("inline_url_embed_preview", Kind::Bool),
    ("invite_required", Kind::Bool),
    ("message_content_allowed_in_email_notifications", Kind::Bool),
    ("name", Kind::Text(40)),
    ("name_changes_disabled", Kind::Bool),
    ("require_e2ee_push_notifications", Kind::Bool),
    ("require_unique_names", Kind::Bool),
    ("send_channel_events_messages", Kind::Bool),
    ("send_welcome_emails", Kind::Bool),
    ("video_chat_provider", Kind::VideoProvider),
    ("waiting_period_threshold", Kind::NonNegativeInt),
    ("want_advertise_in_communities_directory", Kind::Bool),
    ("welcome_message_custom_text", Kind::Text(8000)),
];

enum SettingValue {
    Bool(bool),
    Text(String),
    SmallInt(i16),
    Int(i32),
}

pub(super) struct Change(Vec<(&'static str, SettingValue)>);

pub(super) enum Error {
    Database(tokio_postgres::Error),
    AdministratorRequired,
    OwnerRequired,
    Reconcile(Box<dyn std::error::Error + Send + Sync>),
    InvalidVideoProvider(i16),
}

impl From<tokio_postgres::Error> for Error {
    fn from(error: tokio_postgres::Error) -> Self {
        Self::Database(error)
    }
}

pub(super) struct Prepared<'a> {
    pub transaction: Transaction<'a>,
    pub cache: UserCache,
    pub events: Vec<(Vec<i32>, Value)>,
    pub changed: Map<String, Value>,
}

impl Change {
    pub fn from_form(form: &Form, native: bool) -> Option<Self> {
        let mut accepted = SETTINGS.iter().map(|&(name, _)| name).collect::<Vec<_>>();
        if !native
            && (form.value("video_chat_provider").is_some()
                || form.value("waiting_period_threshold").is_some())
        {
            return None;
        }
        accepted.push("client");
        if !form.ignored_parameters(&accepted).is_empty() {
            return None;
        }
        let mut values = Vec::new();
        for &(name, kind) in SETTINGS {
            let Some(raw) = form.value(name) else {
                continue;
            };
            let value = match kind {
                Kind::Bool => SettingValue::Bool(form.json_bool(name).ok()??),
                Kind::Text(max) => {
                    if raw.contains('\0') || raw.chars().count() > max {
                        return None;
                    }
                    SettingValue::Text(raw.to_owned())
                }
                Kind::Avatar => {
                    if !matches!(raw, "G" | "J") {
                        return None;
                    }
                    SettingValue::Text(raw.to_owned())
                }
                Kind::SmallInt(allowed) => {
                    let value: i16 = serde_json::from_str(raw).ok()?;
                    if !allowed.contains(&value) {
                        return None;
                    }
                    SettingValue::SmallInt(value)
                }
                Kind::NonNegativeInt => {
                    let value: i32 = serde_json::from_str(raw).ok()?;
                    if value < 0 {
                        return None;
                    }
                    SettingValue::Int(value)
                }
                Kind::VideoProvider => SettingValue::SmallInt(serde_json::from_str(raw).ok()?),
            };
            values.push((name, value));
        }
        (!values.is_empty()).then_some(Self(values))
    }

    pub async fn prepare<'tx>(
        &self,
        transaction: Transaction<'tx>,
        actor: i32,
        realm: i32,
        manifest: &CacheManifest,
        video_calls: Option<&video_call_create::Policy>,
    ) -> Result<Option<Prepared<'tx>>, Error> {
        let write = RealmWrite::lock(transaction, actor, realm).await?;
        let selected_provider = self.0.iter().find_map(|(name, value)| match (name, value) {
            (&"video_chat_provider", SettingValue::SmallInt(id)) => Some(*id),
            _ => None,
        });
        let changes_waiting_period = self
            .0
            .iter()
            .any(|(name, _)| *name == "waiting_period_threshold");
        if !write.is_administrator() {
            return if selected_provider.is_some() || changes_waiting_period {
                Err(Error::AdministratorRequired)
            } else {
                Ok(None)
            };
        }
        if !write.is_owner() && changes_waiting_period {
            return Err(Error::OwnerRequired);
        }
        if let Some(id) = selected_provider
            && !matches!(id, 0 | 1)
            && !video_calls.is_some_and(|policy| {
                policy
                    .configured_providers()
                    .any(|provider| provider.registration().1 == id)
            })
        {
            return Err(Error::InvalidVideoProvider(id));
        }
        let tx = &write.transaction;
        let fields = self
            .0
            .iter()
            .map(|&(name, _)| name)
            .collect::<Vec<_>>()
            .join(", ");
        let row = tx.query_one(
            &format!("SELECT plan_type,demo_organization_scheduled_deletion_date IS NOT NULL AS is_demo,{fields}
                      FROM zulip.zerver_realm WHERE id=$1"), &[&realm],
        ).await?;
        for (name, value) in &self.0 {
            let owner_only = matches!(
                *name,
                "invite_required"
                    | "emails_restricted_to_domains"
                    | "disallow_disposable_email_addresses"
            );
            let needs_plan = *name == "expire_saved_messages"
                || *name == "enable_spectator_access" && matches!(value, SettingValue::Bool(true));
            if owner_only && !write.is_owner()
                || needs_plan && row.try_get::<_, i16>("plan_type")? == 2
                || *name == "invite_required" && row.try_get::<_, bool>("is_demo")?
            {
                return Ok(None);
            }
        }
        let Some((cache, recipients)) = manifest.realm_profiles(tx, realm).await? else {
            return Ok(None);
        };
        let mut events = Vec::new();
        let mut changed = Map::new();
        for (name, setting) in &self.0 {
            let name = *name;
            let statement = format!("UPDATE zulip.zerver_realm SET {name}=$2 WHERE id=$1");
            let (previous, value, response) = match setting {
                SettingValue::Bool(value) => {
                    let previous: bool = row.try_get(name)?;
                    if previous == *value {
                        continue;
                    }
                    tx.execute(&statement, &[&realm, value]).await?;
                    (json!(previous), json!(value), json!(value))
                }
                SettingValue::Text(value) => {
                    let previous: &str = row.try_get(name)?;
                    if previous == value {
                        continue;
                    }
                    tx.execute(&statement, &[&realm, value]).await?;
                    (json!(previous), json!(value), json!("updated"))
                }
                SettingValue::SmallInt(value) => {
                    let previous: i16 = row.try_get(name)?;
                    if previous == *value {
                        continue;
                    }
                    tx.execute(&statement, &[&realm, value]).await?;
                    (json!(previous), json!(value), json!(value))
                }
                SettingValue::Int(value) => {
                    let previous: i32 = row.try_get(name)?;
                    if previous == *value {
                        continue;
                    }
                    tx.execute(&statement, &[&realm, value]).await?;
                    (json!(previous), json!(value), json!(value))
                }
            };
            if name == "enable_spectator_access" {
                tx.execute(
                    "UPDATE zulip.zerver_attachment SET is_web_public=NULL WHERE realm_id=$1",
                    &[&realm],
                )
                .await?;
                tx.execute("UPDATE zulip.zerver_archivedattachment SET is_web_public=NULL WHERE realm_id=$1", &[&realm]).await?;
            }
            write
                .audit_as(
                    207,
                    json!({"1":previous, "2":value, "property":name}),
                    Some(actor),
                )
                .await?;
            let event = if name == "allow_message_editing" {
                json!({"type":"realm", "op":"update_dict", "property":"default", "data":{"allow_message_editing":value}})
            } else {
                json!({"type":"realm", "op":"update", "property":name, "value":value})
            };
            events.push((recipients.clone(), event));
            if name == "waiting_period_threshold" {
                events.extend(
                    full_member_maintenance::apply(tx, realm, Some(actor))
                        .await
                        .map_err(Error::Reconcile)?,
                );
            }
            changed.insert(name.to_owned(), response);
        }
        Ok(Some(Prepared {
            transaction: write.transaction,
            cache,
            events,
            changed,
        }))
    }
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let target = if browser {
        "@zulip_django_realm_settings_web"
    } else {
        "@zulip_django_realm_settings_api"
    };
    (StatusCode::NOT_IMPLEMENTED, [("x-accel-redirect", target)]).into_response()
}
