use std::{sync::LazyLock, time::SystemTime};

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use jiter::JsonValue;
use serde_json::{Value, json};
use tokio_postgres::{Error, GenericClient, Transaction};

use crate::{draft_recipients::CHANNEL_RECIPIENT_SQL, draft_text::is_python_whitespace};

use super::{
    database::postgres_sql,
    form::{Form, FormError},
};

pub(super) const PATH: &str = "/api/v1/user_topics";
pub(super) const SESSION_PATH: &str = "/json/user_topics";
pub(super) const MUTED_PATH: &str = "/api/v1/users/me/subscriptions/muted_topics";
pub(super) const MUTED_SESSION_PATH: &str = "/json/users/me/subscriptions/muted_topics";

const MAX_TOPIC_LENGTH: usize = 60;
const INHERIT: i16 = 0;
const MUTED: i16 = 1;
const GUEST: i16 = 600;

#[derive(Clone, Copy)]
enum Channel<'a> {
    Id(Option<i64>),
    Name(&'a str),
}

pub(super) struct TopicUpdate<'a> {
    channel: Channel<'a>,
    topic: &'a str,
    policy: i16,
    legacy: bool,
}

pub(super) enum InputError {
    Form(FormError),
    Policy,
}

impl From<FormError> for InputError {
    fn from(error: FormError) -> Self {
        Self::Form(error)
    }
}

#[derive(Clone, Copy)]
pub(super) enum ChannelError<'a> {
    InvalidId,
    InvalidName(&'a str),
    NotMuted,
}

pub(super) enum Outcome<'a> {
    InvalidChannel(ChannelError<'a>),
    Unchanged,
    Changed([Value; 2]),
}

fn integer(form: &Form, name: &'static str) -> Result<Option<i64>, FormError> {
    let raw = form.value(name).ok_or(FormError::Missing(name))?;
    match JsonValue::parse(raw.as_bytes(), true).map_err(|_| FormError::InvalidJson(name))? {
        JsonValue::Int(value) => Ok(Some(value)),
        JsonValue::BigInt(_) => Ok(None),
        _ => Err(FormError::ExpectedInteger(name)),
    }
}

fn topic(form: &Form) -> Result<&str, FormError> {
    let topic = form.value("topic").ok_or(FormError::Missing("topic"))?;
    if topic.chars().count() > MAX_TOPIC_LENGTH {
        return Err(FormError::TooLong("topic", MAX_TOPIC_LENGTH));
    }
    Ok(if topic == "general chat" { "" } else { topic })
}

impl<'a> TopicUpdate<'a> {
    pub(super) fn for_send(stream: i64, topic: &'a str, policy: i16) -> Self {
        Self {
            channel: Channel::Id(Some(stream)),
            topic,
            policy,
            legacy: false,
        }
    }

    pub(super) fn from_form(form: &'a Form) -> Result<Self, InputError> {
        let channel = Channel::Id(integer(form, "stream_id")?);
        let topic = topic(form)?;
        let policy = integer(form, "visibility_policy")?
            .filter(|value| (0..=3).contains(value))
            .ok_or(InputError::Policy)? as i16;
        Ok(Self {
            channel,
            topic,
            policy,
            legacy: false,
        })
    }

    pub(super) fn from_legacy(form: &'a Form) -> Option<Self> {
        let policy = match form.value("op")? {
            "add" => MUTED,
            "remove" => INHERIT,
            _ => return None,
        };
        let topic = topic(form).ok()?;
        if topic.contains('\0') {
            return None;
        }
        let channel = match (form.value("stream"), form.value("stream_id")) {
            (Some(name), None) if !name.contains('\0') => Channel::Name(name),
            (None, Some(_)) => Channel::Id(Some(integer(form, "stream_id").ok()??)),
            _ => return None,
        };
        Some(Self {
            channel,
            topic,
            policy,
            legacy: true,
        })
    }

    pub(super) async fn apply(
        self,
        transaction: &Transaction<'_>,
        actor: i32,
        realm: i32,
    ) -> Result<Outcome<'a>, Error> {
        static CHANNEL_SQL: LazyLock<String> =
            LazyLock::new(|| postgres_sql(CHANNEL_RECIPIENT_SQL));

        let missing = if self.legacy && self.policy == INHERIT {
            ChannelError::NotMuted
        } else {
            match self.channel {
                Channel::Id(_) => ChannelError::InvalidId,
                Channel::Name(name) => ChannelError::InvalidName(name),
            }
        };
        let stream = match self.channel {
            Channel::Id(stream) => stream,
            Channel::Name(name) => transaction
                .query_opt(
                    "SELECT id FROM zulip.zerver_stream
                 WHERE realm_id = $1 AND UPPER(name::text) = UPPER($2::text)",
                    &[&realm, &name.trim_matches(is_python_whitespace)],
                )
                .await?
                .map(|row| row.try_get(0))
                .transpose()?,
        };
        let Some(stream) = stream else {
            return Ok(Outcome::InvalidChannel(missing));
        };
        // Serialize changes to one user's preferences and the snapshots sent
        // in the two owner events. Other users' preferences use different rows.
        let Some(profile) = transaction
            .query_opt(
                "SELECT role FROM zulip.zerver_userprofile
             WHERE id = $1 AND realm_id = $2 AND is_active FOR NO KEY UPDATE",
                &[&actor, &realm],
            )
            .await?
        else {
            return Ok(Outcome::InvalidChannel(missing));
        };
        let guest = profile.try_get::<_, i16>(0)? == GUEST;
        let now = SystemTime::now();
        let changed = if self.policy == INHERIT {
            // A user can clear a preference after losing access to its channel.
            let Some(_) = transaction
                .query_opt(
                    "SELECT 1 FROM zulip.zerver_stream WHERE id = $1::bigint AND realm_id = $2",
                    &[&stream, &realm],
                )
                .await?
            else {
                return Ok(Outcome::InvalidChannel(missing));
            };
            transaction
                .execute(
                    "DELETE FROM zulip.zerver_usertopic
                 WHERE user_profile_id = $1 AND stream_id = $2::bigint
                   AND UPPER(topic_name::text) = UPPER($3::text)",
                    &[&actor, &stream, &self.topic],
                )
                .await?
                != 0
        } else {
            let Some(channel) = transaction
                .query_opt(CHANNEL_SQL.as_str(), &[&actor, &stream, &realm, &guest])
                .await?
            else {
                return Ok(Outcome::InvalidChannel(missing));
            };
            let recipient: i32 = channel.try_get(0)?;
            // Django checks existing preferences with iexact, then upserts
            // against the lower(topic_name) expression of the unique index.
            transaction.execute(
                "INSERT INTO zulip.zerver_usertopic
                    (user_profile_id, stream_id, recipient_id, topic_name, last_updated, visibility_policy)
                 SELECT $1::integer, $2::bigint, $3::integer, $4::text, $5::timestamptz, $6::smallint
                 WHERE NOT COALESCE((
                     SELECT bool_and(visibility_policy = $6) FROM zulip.zerver_usertopic
                     WHERE user_profile_id = $1
                       AND stream_id = $2::bigint AND UPPER(topic_name::text) = UPPER($4::text)
                 ), FALSE)
                 ON CONFLICT (user_profile_id, stream_id, lower(topic_name)) DO UPDATE SET
                     last_updated = EXCLUDED.last_updated, visibility_policy = EXCLUDED.visibility_policy",
                &[&actor, &stream, &recipient, &self.topic, &now, &self.policy],
            ).await? != 0
        };
        if !changed {
            return Ok(Outcome::Unchanged);
        }

        Ok(Outcome::Changed(
            topic_events(transaction, actor, stream, self.topic, self.policy, now).await?,
        ))
    }
}

pub(super) async fn topic_events(
    transaction: &Transaction<'_>,
    actor: i32,
    stream: i64,
    topic: &str,
    policy: i16,
    now: SystemTime,
) -> Result<[Value; 2], Error> {
    let muted = muted_topics(transaction, actor).await?;
    let timestamp = now
        .duration_since(SystemTime::UNIX_EPOCH)
        .expect("current time")
        .as_secs();
    Ok([
        json!({"type": "muted_topics", "muted_topics": muted}),
        json!({
            "type": "user_topic", "stream_id": stream, "topic_name": topic,
            "last_updated": timestamp, "visibility_policy": policy,
        }),
    ])
}

pub(super) async fn muted_topics(
    database: &impl GenericClient,
    actor: i32,
) -> Result<Vec<(String, String, i64)>, Error> {
    database
        .query(
            "SELECT s.name, t.topic_name, TRUNC(EXTRACT(EPOCH FROM t.last_updated))::bigint
             FROM zulip.zerver_usertopic AS t JOIN zulip.zerver_stream AS s ON s.id = t.stream_id
             WHERE t.user_profile_id = $1 AND t.visibility_policy = 1 AND NOT s.deactivated",
            &[&actor],
        )
        .await?
        .iter()
        .map(|row| Ok((row.try_get(0)?, row.try_get(1)?, row.try_get(2)?)))
        .collect()
}

pub(super) async fn list(database: &impl GenericClient, actor: i32) -> Result<Vec<Value>, Error> {
    database
        .query(
            "SELECT t.stream_id, t.topic_name, TRUNC(EXTRACT(EPOCH FROM t.last_updated))::bigint,
                    t.visibility_policy
             FROM zulip.zerver_usertopic AS t JOIN zulip.zerver_stream AS s ON s.id = t.stream_id
             WHERE t.user_profile_id = $1 AND NOT s.deactivated",
            &[&actor],
        )
        .await?
        .iter()
        .map(|row| {
            Ok(json!({
                "stream_id": row.try_get::<_, i64>(0)?,
                "topic_name": row.try_get::<_, &str>(1)?,
                "last_updated": row.try_get::<_, i64>(2)?,
                "visibility_policy": row.try_get::<_, i16>(3)?,
            }))
        })
        .collect()
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let location = if browser {
        "@zulip_django_user_topics_web"
    } else {
        "@zulip_django_user_topics_api"
    };
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", location)],
    )
        .into_response()
}
