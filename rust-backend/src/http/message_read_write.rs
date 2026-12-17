use std::{num::NonZeroU32, time::SystemTime};

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use tokio_postgres::{Error, Transaction};

use crate::draft_recipients::CHANNEL_RECIPIENT_SQL;

use super::{database::postgres_sql, form::Form};

pub(super) const CHANNEL_PATH: &str = "/api/v1/mark_stream_as_read";
pub(super) const CHANNEL_SESSION_PATH: &str = "/json/mark_stream_as_read";
pub(super) const TOPIC_PATH: &str = "/api/v1/mark_topic_as_read";
pub(super) const TOPIC_SESSION_PATH: &str = "/json/mark_topic_as_read";

const READ: i64 = 1;
pub(super) const ACTIVE_PUSH: i64 = 1 << 12;

pub(super) struct ChannelSelection {
    channel: i64,
    topic: Option<String>,
    check_topic: bool,
}

pub(super) enum Outcome {
    MissingActor,
    MissingChannel,
    MissingTopic(String),
    Updated(Option<Delivery>),
}

pub(super) struct Delivery {
    pub event: Value,
    pub push_message_ids: Vec<i32>,
}

pub(super) fn mobile_queue_name(shard: u32, shards: NonZeroU32) -> String {
    if shards.get() == 1 {
        "missedmessage_mobile_notifications".to_owned()
    } else {
        format!("missedmessage_mobile_notifications_shard{}", shard + 1)
    }
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let location = if browser {
        "@zulip_django_message_read_web"
    } else {
        "@zulip_django_message_read_api"
    };
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", location)],
    )
        .into_response()
}

impl ChannelSelection {
    pub fn from_form(form: &Form, topic_endpoint: bool) -> Option<Self> {
        if form.post_value("method").is_some() {
            return None;
        }
        let channel = serde_json::from_str::<i64>(form.value("stream_id")?).ok()?;
        let (topic, check_topic) = if topic_endpoint {
            let topic = form.value("topic_name")?;
            if topic.contains('\0') {
                return None;
            }
            (
                Some(if topic == "general chat" {
                    String::new()
                } else {
                    topic.to_owned()
                }),
                !topic.is_empty(),
            )
        } else {
            (None, false)
        };
        Some(Self {
            channel,
            topic,
            check_topic,
        })
    }

    pub fn activity_name(&self) -> &'static str {
        if self.topic.is_some() {
            "mark_topic_as_read"
        } else {
            "mark_stream_as_read"
        }
    }

    pub fn fields(&self) -> &'static [&'static str] {
        if self.topic.is_some() {
            &["client", "stream_id", "topic_name"]
        } else {
            &["client", "stream_id"]
        }
    }

    pub async fn apply(
        &self,
        transaction: &Transaction<'_>,
        user: i32,
        realm: i32,
    ) -> Result<Outcome, Error> {
        let Some(row) = transaction
            .query_opt(
                "SELECT role = 600 FROM zulip.zerver_userprofile
             WHERE id = $1 AND realm_id = $2 AND is_active",
                &[&user, &realm],
            )
            .await?
        else {
            return Ok(Outcome::MissingActor);
        };
        let guest: bool = row.try_get(0)?;
        let Some(channel) = transaction
            .query_opt(
                &postgres_sql(CHANNEL_RECIPIENT_SQL),
                &[&user, &self.channel, &realm, &guest],
            )
            .await?
        else {
            return Ok(Outcome::MissingChannel);
        };
        let recipient: i32 = channel.try_get(0)?;
        let topic = self.topic.as_deref();
        // Django checks the topic's existence even if normalization produces an
        // empty string. Its subsequent read update filters only nonempty topics.
        if self.check_topic
            && let Some(topic) = topic
            && !transaction
                .query_one(
                    "SELECT EXISTS (
                    SELECT 1 FROM zulip.zerver_usermessage AS own
                    JOIN zulip.zerver_message AS m ON m.id = own.message_id
                    WHERE own.user_profile_id = $1 AND m.recipient_id = $2
                      AND m.is_channel_message AND upper(m.subject::text) = upper($3::text)
                 )",
                    &[&user, &recipient, &topic],
                )
                .await?
                .try_get::<_, bool>(0)?
        {
            return Ok(Outcome::MissingTopic(topic.to_owned()));
        }
        let topic = topic.filter(|topic| !topic.is_empty());
        let rows = transaction.query(
            "SELECT own.message_id FROM zulip.zerver_usermessage AS own
             JOIN zulip.zerver_message AS m ON m.id = own.message_id
             WHERE own.user_profile_id = $1 AND m.recipient_id = $2 AND (own.flags & 1) = 0
               AND ($3::text IS NULL OR (m.is_channel_message AND upper(m.subject::text) = upper($3)))
             ORDER BY own.message_id FOR UPDATE OF own",
            &[&user, &recipient, &topic],
        ).await?;
        let ids = rows
            .iter()
            .map(|row| row.try_get(0))
            .collect::<Result<Vec<i32>, _>>()?;
        if ids.is_empty() {
            return Ok(Outcome::Updated(None));
        }
        Ok(Outcome::Updated(Some(
            mark_read(transaction, user, realm, &ids).await?,
        )))
    }
}

pub(super) async fn mark_read(
    transaction: &Transaction<'_>,
    user: i32,
    realm: i32,
    messages: &[i32],
) -> Result<Delivery, Error> {
    let event = json!({
        "type": "update_message_flags", "op": "add", "operation": "add", "flag": "read",
        "messages": messages, "all": false,
    });
    if messages.is_empty() {
        return Ok(Delivery {
            event,
            push_message_ids: Vec::new(),
        });
    }
    transaction
        .execute(
            "UPDATE zulip.zerver_usermessage SET flags = flags | $3::bigint
         WHERE user_profile_id = $1 AND message_id = ANY($2)",
            &[&user, &messages, &READ],
        )
        .await?;
    let event_time = SystemTime::now();
    let push_message_ids = clear_push_notifications(transaction, user, messages).await?;
    note_read_count(transaction, user, realm, messages.len() as i32, event_time).await?;
    Ok(Delivery {
        event,
        push_message_ids,
    })
}

pub(super) async fn clear_push_notifications(
    transaction: &Transaction<'_>,
    user: i32,
    messages: &[i32],
) -> Result<Vec<i32>, Error> {
    let rows = transaction
        .query(
            "SELECT message_id FROM zulip.zerver_usermessage
         WHERE user_profile_id = $1 AND message_id = ANY($2) AND (flags & $3::bigint) <> 0
         ORDER BY message_id",
            &[&user, &messages, &ACTIVE_PUSH],
        )
        .await?;
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let ids = rows
        .iter()
        .map(|row| row.try_get(0))
        .collect::<Result<Vec<i32>, _>>()?;
    let registered: bool = transaction.query_one(
        "SELECT EXISTS (SELECT 1 FROM zulip.zerver_pushdevicetoken WHERE user_id = $1)
             OR EXISTS (SELECT 1 FROM zulip.zerver_device WHERE user_id = $1 AND push_token_id IS NOT NULL)",
        &[&user],
    ).await?.try_get(0)?;
    if registered {
        return Ok(ids);
    }
    transaction
        .execute(
            "UPDATE zulip.zerver_usermessage SET flags = flags & ~$3::bigint
         WHERE user_profile_id = $1 AND message_id = ANY($2)",
            &[&user, &ids, &ACTIVE_PUSH],
        )
        .await?;
    Ok(Vec::new())
}

pub(super) async fn note_read_count(
    transaction: &Transaction<'_>,
    user: i32,
    realm: i32,
    count: i32,
    event_time: SystemTime,
) -> Result<(), Error> {
    if count == 0 {
        return Ok(());
    }
    transaction
        .execute(
            "WITH time AS (SELECT $4::timestamptz AS ts), bucket AS (
            SELECT date_trunc('hour', ts, 'UTC') AS floor, ts FROM time
         )
         INSERT INTO zulip.analytics_usercount AS counts
             (user_id, realm_id, property, subgroup, end_time, value)
         SELECT $1, $2, stat.property, NULL,
                CASE WHEN bucket.floor = bucket.ts THEN bucket.floor
                     ELSE bucket.floor + interval '1 hour' END,
                stat.value
         FROM bucket CROSS JOIN (VALUES
              ('messages_read::hour', $3::integer),
              ('messages_read_interactions::hour', 1)
         ) AS stat(property, value)
         ON CONFLICT (user_id, property, end_time) WHERE subgroup IS NULL
         DO UPDATE SET value = counts.value + EXCLUDED.value",
            &[&user, &realm, &count, &event_time],
        )
        .await?;
    Ok(())
}
