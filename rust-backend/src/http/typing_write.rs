use std::collections::BTreeMap;

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use tokio_postgres::{Client, Error, Row};

use crate::{
    draft_recipients::{CHANNEL_RECIPIENT_SQL, DIRECT_RECIPIENTS_SQL},
    draft_text::is_python_whitespace,
    send_permissions::RECURSIVE_GROUP_IDS_SQL,
};

use super::{database::postgres_sql, form::Form, message_access::VISIBLE_MESSAGE};

pub(super) const PATH: &str = "/api/v1/typing";
pub(super) const SESSION_PATH: &str = "/json/typing";
pub(super) const EDIT_PATH: &str = "/api/v1/messages/{id}/typing";
pub(super) const SESSION_EDIT_PATH: &str = "/json/messages/{id}/typing";

enum Target {
    Direct(Vec<i32>),
    Channel { id: i64, topic: String },
    Edit(i64),
}

pub(super) struct Typing {
    op: &'static str,
    target: Target,
    topic_parameter: Option<&'static str>,
}

pub(super) enum Outcome {
    Delegate,
    Quiet,
    Notify(Value, Vec<i32>),
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let location = if browser {
        "@zulip_django_typing_web"
    } else {
        "@zulip_django_typing_api"
    };
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", location)],
    )
        .into_response()
}

impl Typing {
    pub fn from_form(form: &Form, edit: Option<i64>) -> Option<Self> {
        if form.post_value("method").is_some() {
            return None;
        }
        let op = match form.value("op")? {
            "start" => "start",
            "stop" => "stop",
            _ => return None,
        };
        if let Some(message) = edit {
            return Some(Self {
                op,
                target: Target::Edit(message),
                topic_parameter: None,
            });
        }
        let stream = form
            .value("stream_id")
            .map(serde_json::from_str::<Option<i64>>)
            .transpose()
            .ok()?
            .flatten();
        let users = form
            .value("to")
            .map(serde_json::from_str::<Option<Vec<i32>>>)
            .transpose()
            .ok()?
            .flatten();
        let (topic_name, topic_parameter) = match (form.value("topic"), form.value("subject")) {
            (Some(topic), None) => (Some(topic), Some("topic")),
            (None, Some(topic)) => (Some(topic), Some("subject")),
            (None, None) => (None, None),
            (Some(_), Some(_)) => return None,
        };
        let target = match form.value("type").unwrap_or("direct") {
            "direct" => {
                let users = users?;
                if users.is_empty() {
                    return None;
                }
                Target::Direct(users)
            }
            "channel" | "stream" => {
                let topic = topic_name?.trim_matches(is_python_whitespace);
                let topic = if matches!(topic, "general chat" | "(no topic)") {
                    ""
                } else {
                    topic
                };
                Target::Channel {
                    id: stream?,
                    topic: topic.to_owned(),
                }
            }
            _ => return None,
        };
        Some(Self {
            op,
            target,
            topic_parameter,
        })
    }

    pub fn activity_name(&self) -> &'static str {
        match self.target {
            Target::Edit(_) => "send_message_edit_notification_backend",
            _ => "send_notification_backend",
        }
    }

    pub fn processed(&self) -> Vec<&'static str> {
        let mut processed = vec!["client", "op"];
        if !matches!(self.target, Target::Edit(_)) {
            processed.extend(["stream_id", "to", "type"]);
            processed.extend(self.topic_parameter);
        }
        processed
    }

    pub async fn prepare(
        &self,
        database: &Client,
        sender: i32,
        realm: i32,
        channel_limit: usize,
    ) -> Result<Outcome, Error> {
        let Some(actor) = database
            .query_opt(
                "SELECT email, role = 600 AS guest, send_stream_typing_notifications AS channel,
                    send_private_typing_notifications AS direct
             FROM zulip.zerver_userprofile
             WHERE id = $1 AND realm_id = $2 AND is_active AND NOT is_bot",
                &[&sender, &realm],
            )
            .await?
        else {
            return Ok(Outcome::Delegate);
        };
        match &self.target {
            Target::Direct(users) if actor.try_get("direct")? => {
                self.compose_direct(database, &actor, sender, realm, users)
                    .await
            }
            Target::Channel { id, topic } if actor.try_get("channel")? => {
                let guest: bool = actor.try_get("guest")?;
                let Some(recipient) =
                    channel_for_typing(database, sender, realm, *id, guest).await?
                else {
                    return Ok(Outcome::Delegate);
                };
                let Some(users) = channel_users(database, recipient, channel_limit).await? else {
                    return Ok(Outcome::Quiet);
                };
                let email: &str = actor.try_get("email")?;
                Ok(Outcome::Notify(
                    json!({
                        "type": "typing", "op": self.op, "message_type": "stream",
                        "sender": {"email": email, "user_id": sender},
                        "stream_id": id, "topic": topic,
                    }),
                    users,
                ))
            }
            Target::Edit(message) => {
                self.edit(database, &actor, sender, realm, *message, channel_limit)
                    .await
            }
            _ => Ok(Outcome::Delegate),
        }
    }

    async fn compose_direct(
        &self,
        database: &Client,
        actor: &Row,
        sender: i32,
        realm: i32,
        users: &[i32],
    ) -> Result<Outcome, Error> {
        let mut recipients = users.to_vec();
        if !recipients.contains(&sender) {
            recipients.push(sender);
        }
        let ids = recipients
            .iter()
            .map(|&id| i64::from(id))
            .collect::<Vec<_>>();
        let guest: bool = actor.try_get("guest")?;
        let statement = format!(
            "SELECT d.id, d.realm_id, d.email, d.accessible, u.is_active AND u.receives_typing_notifications
             FROM ({}) AS d(id, realm_id, delivery_email, email, deactivated, accessible)
             JOIN zulip.zerver_userprofile AS u ON u.id = d.id",
            postgres_sql(DIRECT_RECIPIENTS_SQL)
        );
        let rows = database
            .query(&statement, &[&sender, &realm, &guest, &ids])
            .await?;
        let rows = rows
            .iter()
            .map(|row| row.try_get(0).map(|id: i32| (id, row)))
            .collect::<Result<BTreeMap<_, _>, _>>()?;
        let mut audience = Vec::new();
        let mut everyone = Vec::new();
        for id in recipients {
            let Some(row) = rows.get(&id) else {
                return Ok(Outcome::Delegate);
            };
            if row.try_get::<_, i32>(1)? != realm
                || (!row.try_get::<_, bool>(3)? && users != [sender])
            {
                return Ok(Outcome::Delegate);
            }
            let email: &str = row.try_get(2)?;
            everyone.push(json!({"email": email, "user_id": id}));
            if row.try_get(4)? {
                audience.push(id);
            }
        }
        let email: &str = actor.try_get("email")?;
        Ok(Outcome::Notify(
            json!({
                "type": "typing", "op": self.op, "message_type": "direct",
                "sender": {"email": email, "user_id": sender}, "recipients": everyone,
            }),
            audience,
        ))
    }

    async fn edit(
        &self,
        database: &Client,
        actor: &Row,
        sender: i32,
        realm: i32,
        message: i64,
        channel_limit: usize,
    ) -> Result<Outcome, Error> {
        let statement = format!("{VISIBLE_MESSAGE}
            SELECT visible.sender_id, recipient.type, recipient.type_id::bigint, m.recipient_id, m.subject
            FROM visible JOIN zulip.zerver_message AS m ON m.id = visible.id
            JOIN zulip.zerver_recipient AS recipient ON recipient.id = m.recipient_id
            JOIN zulip.zerver_realm AS r ON r.id = $2
            LEFT JOIN zulip.zerver_stream AS s ON recipient.type = 2 AND s.id = recipient.type_id
            WHERE r.allow_message_editing AND visible.sender_id = $1
              AND (r.message_content_edit_limit_seconds IS NULL OR statement_timestamp() - m.date_sent
                    <= r.message_content_edit_limit_seconds * interval '1 second')
              AND (recipient.type <> 2 OR NOT s.deactivated)");
        let Some(row) = database
            .query_opt(&statement, &[&sender, &realm, &message])
            .await?
        else {
            return Ok(Outcome::Delegate);
        };
        let recipient: i32 = row.try_get("recipient_id")?;
        let (target, users) = match row.try_get::<_, i16>("type")? {
            2 if actor.try_get("channel")? => {
                let Some(users) = channel_users(database, recipient, channel_limit).await? else {
                    return Ok(Outcome::Quiet);
                };
                let id: i64 = row.try_get("type_id")?;
                let topic: &str = row.try_get("subject")?;
                (
                    json!({"type": "channel", "channel_id": id, "topic": topic}),
                    users,
                )
            }
            3 if actor.try_get("direct")? => {
                let rows = database.query(
                    "SELECT u.id, u.realm_id, u.is_active AND u.receives_typing_notifications AS receives
                     FROM zulip.zerver_subscription AS s
                     JOIN zulip.zerver_userprofile AS u ON u.id = s.user_profile_id
                     WHERE s.recipient_id = $1 ORDER BY u.id",
                    &[&recipient],
                ).await?;
                let mut users = Vec::new();
                for row in rows {
                    if row.try_get::<_, i32>("realm_id")? != realm {
                        return Ok(Outcome::Delegate);
                    }
                    if row.try_get("receives")? {
                        users.push(row.try_get("id")?);
                    }
                }
                (json!({"type": "direct", "user_ids": users}), users)
            }
            _ => return Ok(Outcome::Delegate),
        };
        Ok(Outcome::Notify(
            json!({
                "type": "typing_edit_message", "op": self.op, "sender_id": sender,
                "message_id": message, "recipient": target,
            }),
            users,
        ))
    }
}

async fn channel_users(
    database: &Client,
    recipient: i32,
    limit: usize,
) -> Result<Option<Vec<i32>>, Error> {
    let rows = database
        .query(
            "SELECT u.id, NOT u.long_term_idle AND u.receives_typing_notifications
         FROM zulip.zerver_subscription AS s
         JOIN zulip.zerver_userprofile AS u ON u.id = s.user_profile_id
         WHERE s.recipient_id = $1 AND s.active AND s.is_user_active
         ORDER BY u.id LIMIT $2",
            &[&recipient, &(limit as i64 + 1)],
        )
        .await?;
    if rows.len() > limit {
        return Ok(None);
    }
    let mut users = Vec::new();
    for row in rows {
        if row.try_get(1)? {
            users.push(row.try_get(0)?);
        }
    }
    Ok(Some(users))
}

async fn channel_for_typing(
    database: &Client,
    sender: i32,
    realm: i32,
    stream: i64,
    guest: bool,
) -> Result<Option<i32>, Error> {
    let statement = format!(
        "SELECT access.recipient_id, policy.name = 'role:everyone' AS everyone, s.can_send_message_group_id,
                (s.is_web_public OR (NOT s.invite_only AND NOT $4)
                  OR s.history_public_to_subscribers OR u.can_forge_sender OR EXISTS (
                    SELECT 1 FROM zulip.zerver_subscription AS sub
                    WHERE sub.recipient_id = access.recipient_id AND sub.active
                      AND sub.user_profile_id = u.id
                  )) AS can_send
         FROM ({}) AS access
         JOIN zulip.zerver_stream AS s ON s.id = $2
         JOIN zulip.zerver_userprofile AS u ON u.id = $1
         LEFT JOIN zulip.zerver_namedusergroup AS policy
           ON policy.usergroup_ptr_id = s.can_send_message_group_id
          AND policy.realm_id = $3 AND policy.is_system_group",
        postgres_sql(CHANNEL_RECIPIENT_SQL)
    );
    let Some(row) = database
        .query_opt(&statement, &[&sender, &stream, &realm, &guest])
        .await?
    else {
        return Ok(None);
    };
    if !row.try_get::<_, bool>("can_send")? {
        return Ok(None);
    }
    if row.try_get::<_, Option<bool>>("everyone")? != Some(true) {
        let group: i64 = row.try_get("can_send_message_group_id")?;
        let groups = database
            .query(&postgres_sql(RECURSIVE_GROUP_IDS_SQL), &[&sender])
            .await?;
        let groups = groups
            .iter()
            .map(|row| row.try_get(0))
            .collect::<Result<Vec<i64>, _>>()?;
        if !groups.contains(&group) {
            return Ok(None);
        }
    }
    row.try_get("recipient_id")
}
