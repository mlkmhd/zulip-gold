use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::Value;
use tokio_postgres::{Error, Transaction};

use crate::send_permissions::RECURSIVE_GROUP_IDS_SQL;

use super::{
    database::postgres_sql, form::Form, invitation_write, public_settings::BrandingPolicy,
    realm_write::RealmWrite,
};

pub(super) const PATH: &str = "/api/v1/invites/multiuse";
pub(super) const SESSION_PATH: &str = "/json/invites/multiuse";
pub(super) const FIELDS: &[&str] = &[
    "client",
    "group_ids",
    "include_realm_default_subscriptions",
    "invite_as",
    "invite_expires_in_minutes",
    "stream_ids",
    "welcome_message_custom_text",
];

pub(super) struct Change {
    invite_as: i16,
    include_defaults: bool,
    expires: Option<i32>,
    welcome_text: Option<String>,
}

pub(super) struct Prepared<'a> {
    write: RealmWrite<'a>,
    origin: String,
    content_type: i32,
}

impl Change {
    pub fn from_form(form: &Form, default_minutes: i32) -> Option<Self> {
        if form.value("method").is_some() {
            return None;
        }
        for field in ["stream_ids", "group_ids"] {
            if let Some(raw) = form.value(field) {
                let selected: Vec<i64> = serde_json::from_str(raw).ok()?;
                if !selected.is_empty() {
                    return None;
                }
            }
        }
        let invite_as: i16 = serde_json::from_str(form.value("invite_as").unwrap_or("400")).ok()?;
        if !matches!(invite_as, 100 | 200 | 300 | 400 | 600) {
            return None;
        }
        let expires = match form.value("invite_expires_in_minutes") {
            Some(raw) => serde_json::from_str::<Option<i32>>(raw).ok()?,
            None => Some(default_minutes),
        };
        let welcome_text = form.value("welcome_message_custom_text");
        if welcome_text.is_some_and(|text| text.chars().count() > 8000 || text.contains('\0')) {
            return None;
        }
        Some(Self {
            invite_as,
            include_defaults: form
                .json_bool("include_realm_default_subscriptions")
                .ok()?
                .unwrap_or(false),
            expires,
            welcome_text: welcome_text.map(str::to_owned),
        })
    }

    pub async fn prepare<'a>(
        &self,
        tx: Transaction<'a>,
        actor: i32,
        realm: i32,
        branding: &BrandingPolicy,
    ) -> Result<Option<Prepared<'a>>, Error> {
        let write = RealmWrite::lock(tx, actor, realm).await?;
        if !write.has_actor()
            || (self.invite_as == 100 && !write.is_owner())
            || ((matches!(self.invite_as, 200 | 300) || self.welcome_text.is_some())
                && !write.is_administrator())
        {
            return Ok(None);
        }
        let Some(row) = write.transaction.query_opt(
            "SELECT r.string_id, r.create_multiuse_invite_group_id, t.id AS content_type
             FROM zulip.zerver_userprofile u
             JOIN zulip.zerver_realm r ON r.id = u.realm_id
             JOIN zulip.django_content_type t ON t.app_label = 'zerver' AND t.model = 'multiuseinvite'
             WHERE u.id = $1 AND r.id = $2 AND u.role <> 600 AND NOT u.is_bot",
            &[&actor, &realm],
        ).await? else {
            return Ok(None);
        };
        let permission: i64 = row.try_get("create_multiuse_invite_group_id")?;
        let groups = write
            .transaction
            .query(&postgres_sql(RECURSIVE_GROUP_IDS_SQL), &[&actor])
            .await?;
        let mut allowed = false;
        for group in groups {
            if group.try_get::<_, i64>(0)? == permission {
                allowed = true;
                break;
            }
        }
        if !allowed {
            return Ok(None);
        }
        Ok(Some(Prepared {
            write,
            origin: branding.realm_url(row.try_get("string_id")?),
            content_type: row.try_get("content_type")?,
        }))
    }
}

impl Prepared<'_> {
    pub async fn apply(&self, change: &Change) -> Result<Option<(String, Vec<i32>)>, Error> {
        let tx = &self.write.transaction;
        let id: i64 = tx.query_one(
            "INSERT INTO zulip.zerver_multiuseinvite
                (invited_as, include_realm_default_subscriptions, status, referred_by_id, realm_id, welcome_message_custom_text)
             VALUES ($1, $2, 0, $3, $4, $5) RETURNING id",
            &[&change.invite_as, &change.include_defaults, &self.write.actor, &self.write.realm, &change.welcome_text],
        ).await?.try_get(0)?;
        for _ in 0..3 {
            // Every character contributes five independent random bits, as in Django.
            let alphabet = b"abcdefghijklmnopqrstuvwxyz234567";
            let key: String = rand::random::<[u8; 24]>()
                .into_iter()
                .map(|byte| alphabet[usize::from(byte & 31)] as char)
                .collect();
            let inserted = tx.execute(
                "WITH sent AS (SELECT clock_timestamp() AS sent_at)
                 INSERT INTO zulip.confirmation_confirmation
                    (object_id, date_sent, confirmation_key, content_type_id, type, realm_id, expiry_date)
                 SELECT $1, sent.sent_at, $2, $3, 6, $4, sent.sent_at + $5::integer * interval '1 minute' FROM sent
                 ON CONFLICT (type, confirmation_key) DO NOTHING",
                &[&id, &key, &self.content_type, &self.write.realm, &change.expires],
            ).await?;
            if inserted == 1 {
                let audience =
                    invitation_write::audience(tx, self.write.realm, self.write.actor).await?;
                return Ok(Some((format!("{}/join/{key}/", self.origin), audience)));
            }
        }
        Ok(None)
    }

    pub async fn commit(self) -> Result<(), Error> {
        self.write.transaction.commit().await
    }
}

pub(super) fn notification() -> Value {
    serde_json::json!({"type":"invites_changed"})
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let location = if browser {
        "@zulip_django_multiuse_invite_web"
    } else {
        "@zulip_django_multiuse_invite_api"
    };
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", location)],
    )
        .into_response()
}
