use std::time::SystemTime;

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use tokio_postgres::{Error, Transaction, error::SqlState};

use crate::send_permissions::RECURSIVE_GROUP_IDS_SQL;

use super::{
    database::postgres_sql,
    form::Form,
    message_delete_write::{self, Channel, Event, Prepared},
    user_topics,
};

pub(super) const PATH: &str = "/api/v1/streams/{id}/delete_topic";
pub(super) const SESSION_PATH: &str = "/json/streams/{id}/delete_topic";
const BATCH_SIZE: usize = 100;

pub(super) struct Topic {
    channel: i64,
    name: String,
}

impl Topic {
    pub fn from_form(channel: i64, form: &Form) -> Option<Self> {
        let name = form.value("topic_name")?;
        if form.value("method").is_some() || !name.is_ascii() || name.contains('\0') {
            return None;
        }
        Some(Self {
            channel,
            name: if name == "general chat" { "" } else { name }.to_owned(),
        })
    }

    pub async fn prepare<'tx>(
        &self,
        transaction: Transaction<'tx>,
        actor: i32,
        realm: i32,
    ) -> Result<Option<Prepared<'tx>>, Error> {
        let row = match transaction.query_opt(
            "SELECT c.name, c.recipient_id, c.first_message_id, c.invite_only,
                    c.history_public_to_subscribers, c.can_subscribe_group_id, c.can_add_subscribers_group_id,
                    EXISTS(SELECT 1 FROM zulip.zerver_subscription AS s
                           WHERE s.recipient_id=c.recipient_id AND s.user_profile_id=$3 AND s.active) AS subscribed
               FROM zulip.zerver_stream c
               JOIN zulip.zerver_realm r ON r.id=c.realm_id
               JOIN zulip.zerver_userprofile u ON u.id=$3 AND u.realm_id=r.id AND u.is_active
              WHERE c.id=$1 AND c.realm_id=$2 AND NOT c.deactivated AND NOT r.deactivated
                AND u.role IN (100, 200) FOR NO KEY UPDATE OF c NOWAIT",
            &[&self.channel, &realm, &actor],
        ).await {
            Ok(row) => row,
            Err(error) if error.code() == Some(&SqlState::LOCK_NOT_AVAILABLE) => return Ok(None),
            Err(error) => return Err(error),
        };
        let Some(row) = row else { return Ok(None) };
        let shared_history: bool = row.try_get("history_public_to_subscribers")?;
        let private: bool = row.try_get("invite_only")?;
        if private && !row.try_get::<_, bool>("subscribed")? {
            let subscribe: i64 = row.try_get("can_subscribe_group_id")?;
            let add: i64 = row.try_get("can_add_subscribers_group_id")?;
            let mut allow = false;
            for row in transaction
                .query(&postgres_sql(RECURSIVE_GROUP_IDS_SQL), &[&actor])
                .await?
            {
                let id: i64 = row.try_get(0)?;
                if id == subscribe || id == add {
                    allow = true;
                    break;
                }
            }
            if !allow {
                return Ok(None);
            }
        }
        let recipient: i32 = row.try_get("recipient_id")?;
        let channel = Channel {
            id: self.channel,
            name: row.try_get("name")?,
            first: row.try_get("first_message_id")?,
            topic_for_event: self.name.to_ascii_lowercase(),
        };
        let protected = private && !shared_history;
        let limit = (BATCH_SIZE + 1) as i64;
        let messages = match transaction
            .query(
                "SELECT m.id FROM zulip.zerver_message m
              WHERE m.realm_id=$1 AND m.recipient_id=$2 AND m.is_channel_message
                AND upper(m.subject::text)=upper($3::text)
                AND (NOT $4 OR EXISTS(SELECT 1 FROM zulip.zerver_usermessage own
                                    WHERE own.message_id=m.id AND own.user_profile_id=$5))
              ORDER BY m.id DESC LIMIT $6 FOR UPDATE OF m NOWAIT",
                &[&realm, &recipient, &self.name, &protected, &actor, &limit],
            )
            .await
        {
            Ok(rows) => rows,
            Err(error) if error.code() == Some(&SqlState::LOCK_NOT_AVAILABLE) => return Ok(None),
            Err(error) => return Err(error),
        };
        if messages.len() > BATCH_SIZE {
            return Ok(None);
        }
        let mut events = Vec::new();
        let mut push_removals = Default::default();
        if !messages.is_empty() {
            let ids = messages
                .iter()
                .rev()
                .map(|row| row.try_get::<_, i32>(0))
                .collect::<Result<Vec<_>, _>>()?;
            let Some(archived) =
                message_delete_write::archive(&transaction, actor, realm, &ids, recipient, true)
                    .await?
            else {
                return Ok(None);
            };
            events = message_delete_write::deletion_events(
                &transaction,
                realm,
                recipient,
                &ids,
                Some(channel),
                archived.audience,
            )
            .await?;
            push_removals = archived.push_removals;
        }
        let cleared = transaction.query(
            "DELETE FROM zulip.zerver_usertopic t
              WHERE t.stream_id=$1 AND upper(t.topic_name::text)=upper($2::text)
                AND (NOT $3 OR NOT EXISTS(
                    SELECT 1 FROM zulip.zerver_usermessage um
                    JOIN zulip.zerver_message m ON m.id=um.message_id
                    WHERE um.user_profile_id=t.user_profile_id AND m.recipient_id=$4 AND m.is_channel_message
                      AND upper(m.subject::text)=upper($2::text)
                )) RETURNING t.user_profile_id",
            &[&self.channel, &self.name, &protected, &recipient],
        ).await?;
        let mut users = cleared
            .iter()
            .map(|row| row.try_get::<_, i32>(0))
            .collect::<Result<Vec<_>, _>>()?;
        users.sort_unstable();
        users.dedup();
        let now = SystemTime::now();
        for user in users {
            for payload in
                user_topics::topic_events(&transaction, user, self.channel, &self.name, 0, now)
                    .await?
            {
                events.push(Event {
                    recipients: vec![user],
                    payload,
                });
            }
        }
        Ok(Some(Prepared {
            transaction,
            push_removals,
            events,
        }))
    }
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let target = if browser {
        "@zulip_django_topic_delete_web"
    } else {
        "@zulip_django_topic_delete_api"
    };
    (StatusCode::NOT_IMPLEMENTED, [("x-accel-redirect", target)]).into_response()
}
