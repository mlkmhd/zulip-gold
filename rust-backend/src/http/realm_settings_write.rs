use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::{Map, Value, json};
use tokio_postgres::{Error, Transaction};

use super::{
    api_key_write::CacheManifest, form::Form, realm_write::RealmWrite,
    user_settings_write::UserCache,
};

pub(super) const PATH: &str = "/api/v1/realm";
pub(super) const SESSION_PATH: &str = "/json/realm";
// Django walks the endpoint parameters in definition order. Use this order for audits and events.
const BOOLEAN_SETTINGS: &[&str] = &[
    "allow_message_editing",
    "avatar_changes_disabled",
    "digest_emails_enabled",
    "email_changes_disabled",
    "enable_guest_user_dm_warning",
    "enable_guest_user_indicator",
    "enable_read_receipts",
    "enable_reaction_notifications",
    "enable_spectator_access",
    "inline_image_preview",
    "inline_url_embed_preview",
    "message_content_allowed_in_email_notifications",
    "name_changes_disabled",
    "require_unique_names",
    "send_channel_events_messages",
    "send_welcome_emails",
];

pub(super) struct Change(Vec<(&'static str, bool)>);

pub(super) struct Prepared<'a> {
    pub transaction: Transaction<'a>,
    pub cache: UserCache,
    pub events: Vec<Value>,
    pub recipients: Vec<i32>,
    pub changed: Map<String, Value>,
}

impl Change {
    pub fn from_form(form: &Form) -> Option<Self> {
        let mut accepted = BOOLEAN_SETTINGS.to_vec();
        accepted.push("client");
        if !form.ignored_parameters(&accepted).is_empty() {
            return None;
        }
        let mut values = Vec::new();
        for &name in BOOLEAN_SETTINGS {
            if let Some(value) = form.json_bool(name).ok()? {
                values.push((name, value));
            }
        }
        (!values.is_empty()).then_some(Self(values))
    }

    pub async fn prepare<'tx>(
        &self,
        transaction: Transaction<'tx>,
        actor: i32,
        realm: i32,
        manifest: &CacheManifest,
    ) -> Result<Option<Prepared<'tx>>, Error> {
        let write = RealmWrite::lock(transaction, actor, realm).await?;
        if !write.is_administrator() {
            return Ok(None);
        }
        let tx = &write.transaction;
        let fields = BOOLEAN_SETTINGS.join(", ");
        let row = tx
            .query_one(
                &format!("SELECT plan_type,{fields} FROM zulip.zerver_realm WHERE id=$1"),
                &[&realm],
            )
            .await?;
        if self.0.contains(&("enable_spectator_access", true))
            && row.try_get::<_, i16>("plan_type")? == 2
        {
            return Ok(None);
        }
        let Some((cache, recipients)) = manifest.realm_profiles(tx, realm).await? else {
            return Ok(None);
        };
        let mut events = Vec::new();
        let mut changed = Map::new();
        for &(name, value) in &self.0 {
            let previous: bool = row.try_get(name)?;
            if previous == value {
                continue;
            }
            tx.execute(
                &format!("UPDATE zulip.zerver_realm SET {name}=$2 WHERE id=$1"),
                &[&realm, &value],
            )
            .await?;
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
            events.push(if name == "allow_message_editing" {
                json!({"type":"realm", "op":"update_dict", "property":"default", "data":{"allow_message_editing":value}})
            } else {
                json!({"type":"realm", "op":"update", "property":name, "value":value})
            });
            changed.insert(name.to_owned(), json!(value));
        }
        Ok(Some(Prepared {
            transaction: write.transaction,
            cache,
            events,
            recipients,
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
