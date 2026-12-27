use std::collections::HashSet;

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

pub(super) enum Kind {
    Multiuse,
    Email,
}

pub(super) struct Change {
    pub invite_as: i16,
    pub include_defaults: bool,
    pub expires: Option<i32>,
    pub welcome_text: Option<String>,
    pub channels: Vec<i64>,
    pub groups: Vec<i64>,
}

pub(super) struct Prepared<'a> {
    pub write: RealmWrite<'a>,
    origin: String,
    pub content_type: i32,
}

impl Change {
    pub fn from_form(form: &Form, default_minutes: i32) -> Option<Self> {
        if form.value("method").is_some() {
            return None;
        }
        let selections = |field| -> Option<Vec<i64>> {
            let mut ids: Vec<i64> = serde_json::from_str(form.value(field).unwrap_or("[]")).ok()?;
            ids.sort_unstable();
            ids.dedup();
            Some(ids)
        };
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
            channels: selections("stream_ids")?,
            groups: selections("group_ids")?,
        })
    }

    pub async fn prepare<'a>(
        &self,
        tx: Transaction<'a>,
        actor: i32,
        realm: i32,
        branding: &BrandingPolicy,
        native: bool,
    ) -> Result<Option<Prepared<'a>>, Error> {
        self.prepare_kind(tx, actor, realm, branding, Kind::Multiuse, native)
            .await
    }

    pub async fn prepare_kind<'a>(
        &self,
        tx: Transaction<'a>,
        actor: i32,
        realm: i32,
        branding: &BrandingPolicy,
        kind: Kind,
        native: bool,
    ) -> Result<Option<Prepared<'a>>, Error> {
        let write = RealmWrite::lock(tx, actor, realm).await?;
        if !write.has_actor()
            || (self.invite_as == 100 && !write.is_owner())
            || ((matches!(self.invite_as, 200 | 300) || self.welcome_text.is_some())
                && !write.is_administrator())
        {
            return Ok(None);
        }
        let model = match kind {
            Kind::Multiuse => "multiuseinvite",
            Kind::Email => "preregistrationuser",
        };
        let Some(row) = write.transaction.query_opt(
            "SELECT r.string_id, CASE WHEN $3::text = 'multiuseinvite' THEN r.create_multiuse_invite_group_id
                                      ELSE r.can_invite_users_group_id END AS permission_id,
                    r.can_add_subscribers_group_id,
                    r.can_manage_all_groups_id, t.id AS content_type
             FROM zulip.zerver_userprofile u
             JOIN zulip.zerver_realm r ON r.id = u.realm_id
             JOIN zulip.django_content_type t ON t.app_label = 'zerver' AND t.model = $3
             WHERE u.id = $1 AND r.id = $2 AND u.role <> 600 AND NOT u.is_bot",
            &[&actor, &realm, &model],
        ).await? else {
            return Ok(None);
        };
        let subdomain: &str = row.try_get("string_id")?;
        if native && (!subdomain.is_empty()
            || !self.groups.is_empty()
            || self.welcome_text.as_ref().is_some_and(|text| !text.is_empty())
            || self.expires.is_some_and(|minutes| minutes <= 0)
            || write.transaction.query_one(
                "SELECT EXISTS (SELECT 1 FROM zulip.zerver_stream s
                 WHERE s.id=ANY($1::bigint[]) AND (s.realm_id<>$2 OR s.invite_only OR s.deactivated))",
                &[&self.channels, &realm],
            ).await?.try_get::<_, bool>(0)?) {
            return Ok(None);
        }
        let groups: HashSet<i64> = write
            .transaction
            .query(&postgres_sql(RECURSIVE_GROUP_IDS_SQL), &[&actor])
            .await?
            .iter()
            .map(|row| row.try_get(0))
            .collect::<Result<_, Error>>()?;
        if !groups.contains(&row.try_get::<_, i64>("permission_id")?) {
            return Ok(None);
        }
        if !self.channels.is_empty() {
            let realm_subscribe_permission = write.is_administrator()
                || groups.contains(&row.try_get::<_, i64>("can_add_subscribers_group_id")?);
            if !self
                .can_assign_channels(&write, &groups, realm_subscribe_permission)
                .await?
            {
                return Ok(None);
            }
        }
        if !self.groups.is_empty()
            && !self
                .can_assign_groups(&write, &groups, row.try_get("can_manage_all_groups_id")?)
                .await?
        {
            return Ok(None);
        }
        Ok(Some(Prepared {
            write,
            origin: if native {
                branding.root_domain_uri.clone()
            } else {
                branding.realm_url(subdomain)
            },
            content_type: row.try_get("content_type")?,
        }))
    }

    async fn can_assign_channels(
        &self,
        write: &RealmWrite<'_>,
        groups: &HashSet<i64>,
        realm_subscribe_permission: bool,
    ) -> Result<bool, Error> {
        let rows = write.transaction.query(
            "SELECT s.invite_only, s.is_web_public, s.can_subscribe_group_id, s.can_add_subscribers_group_id,
                    s.can_administer_channel_group_id,
                    EXISTS(SELECT 1 FROM zulip.zerver_subscription AS p
                           WHERE p.user_profile_id=$3 AND p.recipient_id=s.recipient_id AND p.active) AS subscribed,
                    EXISTS(SELECT 1 FROM zulip.zerver_defaultstream AS d
                           WHERE d.realm_id=s.realm_id AND d.stream_id=s.id) AS default_channel
             FROM zulip.zerver_stream AS s
             WHERE s.id=ANY($1) AND s.realm_id=$2 AND NOT s.deactivated",
            &[&self.channels, &write.realm, &write.actor],
        ).await?;
        if rows.len() != self.channels.len() {
            return Ok(false);
        }
        for row in rows {
            let can_add = groups.contains(&row.try_get::<_, i64>("can_add_subscribers_group_id")?);
            let content_access = !row.try_get::<_, bool>("invite_only")?
                || row.try_get::<_, bool>("is_web_public")?
                || row.try_get::<_, bool>("subscribed")?
                || can_add
                || groups.contains(&row.try_get::<_, i64>("can_subscribe_group_id")?);
            let can_assign = realm_subscribe_permission
                || row.try_get::<_, bool>("default_channel")?
                || can_add
                || groups.contains(&row.try_get::<_, i64>("can_administer_channel_group_id")?);
            if !content_access || !can_assign {
                return Ok(false);
            }
        }
        Ok(true)
    }

    async fn can_assign_groups(
        &self,
        write: &RealmWrite<'_>,
        groups: &HashSet<i64>,
        realm_manage_permission: i64,
    ) -> Result<bool, Error> {
        let rows = write.transaction.query(
            "SELECT g.can_manage_group_id, g.can_add_members_group_id
             FROM zulip.zerver_namedusergroup AS g
             JOIN zulip.zerver_usergroup AS base ON base.id = g.usergroup_ptr_id AND base.realm_id = g.realm_id
             WHERE g.usergroup_ptr_id=ANY($1) AND g.realm_id=$2 AND NOT g.deactivated AND NOT g.is_system_group
             ORDER BY g.usergroup_ptr_id
             FOR UPDATE OF g, base",
            &[&self.groups, &write.realm],
        ).await?;
        if rows.len() != self.groups.len() {
            return Ok(false);
        }
        if groups.contains(&realm_manage_permission) {
            return Ok(true);
        }
        for row in rows {
            if !groups.contains(&row.try_get::<_, i64>("can_manage_group_id")?)
                && !groups.contains(&row.try_get::<_, i64>("can_add_members_group_id")?)
            {
                return Ok(false);
            }
        }
        Ok(true)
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
        if !change.channels.is_empty() {
            tx.execute(
                "INSERT INTO zulip.zerver_multiuseinvite_streams (multiuseinvite_id, stream_id)
                 SELECT $1, id FROM unnest($2::bigint[]) AS id",
                &[&id, &change.channels],
            )
            .await?;
        }
        if !change.groups.is_empty() {
            tx.execute(
                "INSERT INTO zulip.zerver_multiuseinvite_groups (multiuseinvite_id, namedusergroup_id)
                 SELECT $1, id FROM unnest($2::bigint[]) AS id",
                &[&id, &change.groups],
            ).await?;
        }
        for _ in 0..3 {
            let key = invitation_write::confirmation_key();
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
