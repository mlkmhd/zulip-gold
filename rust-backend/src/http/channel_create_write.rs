use std::collections::BTreeMap;

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use tokio_postgres::{Error, Transaction, error::SqlState};

use crate::{
    draft_text::is_python_whitespace, message_topic::validate_topic,
    send_permissions::RECURSIVE_GROUP_IDS_SQL,
};

use super::{
    channel_details,
    database::postgres_sql,
    form::Form,
    realm_write::RealmWrite,
    scheduled_body::{Body, Linkifiers},
    scheduled_emoji::Emoji,
    scheduled_mentions::Mentions,
};

pub(super) const PATH: &str = "/api/v1/channels/create";
pub(super) const SESSION_PATH: &str = "/json/channels/create";
pub(super) const FIELDS: &[&str] = &[
    "client",
    "announce",
    "default_push_notifications",
    "description",
    "folder_id",
    "history_public_to_subscribers",
    "invite_only",
    "is_default_stream",
    "is_web_public",
    "message_retention_days",
    "name",
    "subscribers",
    "topics_policy",
];
const CUSTOM_PERMISSIONS: &[&str] = &[
    "can_add_subscribers_group",
    "can_administer_channel_group",
    "can_create_topic_group",
    "can_delete_any_message_group",
    "can_delete_own_message_group",
    "can_move_messages_out_of_channel_group",
    "can_move_messages_within_channel_group",
    "can_remove_subscribers_group",
    "can_resolve_topics_group",
    "can_send_message_group",
    "can_subscribe_group",
];

pub(super) struct Change {
    name: String,
    description: String,
    rendered_description: String,
    folder: Option<i64>,
    invite_only: bool,
    public_history: bool,
    push_notifications: bool,
    topics_policy: i16,
}

pub(super) struct Prepared<'a> {
    pub transaction: Transaction<'a>,
    pub id: i64,
    pub event: Value,
    pub recipients: Vec<i32>,
}

impl Change {
    pub fn from_form(form: &Form) -> Option<Self> {
        if form.value("method").is_some()
            || CUSTOM_PERMISSIONS
                .iter()
                .any(|name| form.value(name).is_some())
            || form.json_bool("is_default_stream").ok()?.unwrap_or(false)
            || form.json_bool("is_web_public").ok()?.unwrap_or(false)
            || !serde_json::from_str::<Vec<i32>>(form.value("subscribers")?)
                .ok()?
                .is_empty()
        {
            return None;
        }
        form.json_bool("announce").ok()?;
        if let Some(retention) = form.value("message_retention_days")
            && serde_json::from_str::<String>(retention).ok()? != "realm_default"
        {
            return None;
        }
        let name = form.value("name")?.trim_matches(is_python_whitespace);
        if name.is_empty() || name.chars().count() > 60 || validate_topic(name).is_err() {
            return None;
        }
        let (description, rendered_description) =
            render_description(form.value("description").unwrap_or_default())?;
        let folder = form
            .value("folder_id")
            .map(serde_json::from_str::<Option<i64>>)
            .transpose()
            .ok()?
            .flatten();
        let invite_only = form.json_bool("invite_only").ok()?.unwrap_or(false);
        let supplied_history = form.json_bool("history_public_to_subscribers").ok()?;
        let public_history = !invite_only || supplied_history.unwrap_or(false);
        let topics_policy = match form
            .value("topics_policy")
            .map(serde_json::from_str::<Option<String>>)
            .transpose()
            .ok()?
            .flatten()
            .as_deref()
        {
            None | Some("inherit") => 1,
            Some("allow_empty_topic") => 2,
            Some("disable_empty_topic") => 3,
            Some("empty_topic_only") => 4,
            Some(_) => return None,
        };
        Some(Self {
            name: name.to_owned(),
            description,
            rendered_description,
            folder,
            invite_only,
            public_history,
            push_notifications: form
                .json_bool("default_push_notifications")
                .ok()?
                .unwrap_or(false),
            topics_policy,
        })
    }

    pub async fn prepare<'tx>(
        &self,
        transaction: Transaction<'tx>,
        actor: i32,
        realm: i32,
    ) -> Result<Option<Prepared<'tx>>, Box<dyn std::error::Error + Send + Sync>> {
        let write = RealmWrite::lock(transaction, actor, realm).await?;
        if !write.has_actor() || (self.push_notifications && !write.is_administrator()) {
            return Ok(None);
        }
        let tx = &write.transaction;
        let Some(row) = tx.query_opt(
            "SELECT CASE WHEN $4 THEN r.can_create_private_channel_group_id ELSE r.can_create_public_channel_group_id END,
                    r.can_set_topics_policy_group_id
             FROM zulip.zerver_realm r
             JOIN zulip.zerver_userprofile u ON u.id=$2 AND u.realm_id=r.id AND u.role<>600
             WHERE r.id=$1
               AND NOT EXISTS(SELECT 1 FROM zulip.zerver_stream c WHERE c.realm_id=$1 AND upper(c.name::text)=upper($3::text))
               AND ($5::bigint IS NULL OR EXISTS(SELECT 1 FROM zulip.zerver_channelfolder f WHERE f.id=$5 AND f.realm_id=$1))
               AND ($6 OR NOT EXISTS(SELECT 1 FROM zulip.zerver_realmfilter linkifier WHERE linkifier.realm_id=$1))",
            &[&realm, &actor, &self.name, &self.invite_only, &self.folder, &self.description.is_empty()],
        ).await? else {
            return Ok(None);
        };
        let create_group: i64 = row.try_get(0)?;
        let topic_group: i64 = row.try_get(1)?;
        let mut create = false;
        let mut settings = self.topics_policy == 1 || write.is_administrator();
        for row in tx
            .query(&postgres_sql(RECURSIVE_GROUP_IDS_SQL), &[&actor])
            .await?
        {
            let id: i64 = row.try_get(0)?;
            create |= id == create_group;
            settings |= id == topic_group;
        }
        if !create || !settings {
            return Ok(None);
        }
        let groups: BTreeMap<String, i64> = tx.query(
            "SELECT name, usergroup_ptr_id FROM zulip.zerver_namedusergroup
             WHERE realm_id=$1 AND is_system_group AND name IN ('role:everyone', 'role:nobody', 'role:administrators')",
            &[&realm],
        ).await?.iter().map(|row| Ok((row.try_get(0)?, row.try_get(1)?))).collect::<Result<_, Error>>()?;
        let (Some(everyone), Some(nobody), Some(admins)) = (
            groups.get("role:everyone"),
            groups.get("role:nobody"),
            groups.get("role:administrators"),
        ) else {
            return Ok(None);
        };
        let manager: i64 = tx
            .query_one(
                "INSERT INTO zulip.zerver_usergroup (realm_id) VALUES ($1) RETURNING id",
                &[&realm],
            )
            .await?
            .try_get(0)?;
        tx.execute(
            "INSERT INTO zulip.zerver_usergroupmembership (user_group_id,user_profile_id) VALUES ($1,$2)",
            &[&manager, &actor],
        ).await?;
        let row = match tx.query_one(
            "INSERT INTO zulip.zerver_stream (
                name, date_created, deactivated, description, rendered_description, invite_only,
                history_public_to_subscribers, is_web_public, creator_id, realm_id, folder_id,
                topics_policy, default_push_notifications, can_add_subscribers_group_id,
                can_administer_channel_group_id, can_create_topic_group_id, can_delete_any_message_group_id,
                can_delete_own_message_group_id, can_move_messages_out_of_channel_group_id,
                can_move_messages_within_channel_group_id, can_remove_subscribers_group_id,
                can_send_message_group_id, can_subscribe_group_id, can_resolve_topics_group_id
             ) VALUES ($1, clock_timestamp(), false, $2, $3, $4, $5, false, $6, $7, $8, $9, $10,
                       $11, $12, $13, $11, $11, $11, $11, $14, $13, $11, $11) RETURNING id",
            &[&self.name, &self.description, &self.rendered_description, &self.invite_only,
              &self.public_history, &actor, &realm, &self.folder, &self.topics_policy, &self.push_notifications,
              nobody, &manager, everyone, admins],
        ).await {
            Ok(row) => row,
            Err(error) if error.code() == Some(&SqlState::UNIQUE_VIOLATION) => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let id: i64 = row.try_get(0)?;
        let recipient: i32 = tx
            .query_one(
                "INSERT INTO zulip.zerver_recipient (type, type_id) VALUES (2,$1::bigint::integer) RETURNING id",
                &[&id],
            )
            .await?
            .try_get(0)?;
        tx.execute(
            "UPDATE zulip.zerver_stream SET recipient_id=$2 WHERE id=$1",
            &[&id, &recipient],
        )
        .await?;
        tx.execute(
            "INSERT INTO zulip.zerver_realmauditlog
                (realm_id,acting_user_id,event_type,event_time,extra_data,backfilled,modified_stream_id)
             VALUES ($1,$2,601,clock_timestamp(),'{}'::jsonb,false,$3)",
            &[&realm, &actor, &id],
        ).await?;
        let recipients = tx
            .query(
                "SELECT id FROM zulip.zerver_userprofile WHERE realm_id=$1 AND is_active
               AND (CASE WHEN $3 THEN role IN (100,200) OR id=$2 ELSE role<>600 END) ORDER BY id",
                &[&realm, &actor, &self.invite_only],
            )
            .await?
            .iter()
            .map(|row| row.try_get(0))
            .collect::<Result<_, Error>>()?;
        let stream = channel_details::load_created_channel(tx, realm, id).await?;
        let event =
            json!({"type":"stream", "op":"create", "streams":[stream], "for_unarchiving":false});
        Ok(Some(Prepared {
            transaction: write.transaction,
            id,
            event,
            recipients,
        }))
    }
}

pub(super) fn render_description(raw: &str) -> Option<(String, String)> {
    if raw.len() > 1024
        || !raw.is_ascii()
        || raw.contains(['\0', '@', '#', '\r', ':', '<', '>', '[', ']'])
    {
        return None;
    }
    let description = raw.replace('\n', " ");
    let body = Body::render_with_rules(
        description.clone(),
        None,
        &Emoji::default(),
        "",
        &Mentions::default(),
        &Linkifiers::default(),
    )?;
    Some((description, body.html))
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let target = if browser {
        "@zulip_django_channel_create_web"
    } else {
        "@zulip_django_channel_create_api"
    };
    (StatusCode::NOT_IMPLEMENTED, [("x-accel-redirect", target)]).into_response()
}
