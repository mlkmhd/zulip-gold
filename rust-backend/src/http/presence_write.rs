use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::{
    extract::Request,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio_postgres::{Error, Transaction};

use super::{form::Form, realm_presence::Selection};
use crate::presence::{UtcInstant, legacy_presence};

pub(super) const PATH: &str = "/api/v1/users/me/presence";
pub(super) const SESSION_PATH: &str = "/json/users/me/presence";
pub(super) const FIELDS: &[&str] = &[
    "client",
    "history_limit_days",
    "last_update_id",
    "new_user_input",
    "ping_only",
    "slim_presence",
    "status",
];

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PresenceWritePolicy {
    pub min_update_seconds: u64,
    pub online_after_seconds: u64,
    pub legacy_offset_seconds: i64,
    pub event_limit: usize,
    pub visibility_limits: bool,
}

impl PresenceWritePolicy {
    pub(super) fn validate(&self) -> Result<(), &'static str> {
        let epoch = UtcInstant::from_epoch_microseconds(0).expect("Unix epoch");
        legacy_presence(epoch, epoch, self.legacy_offset_seconds)
            .map(|_| ())
            .ok_or("Unsupported legacy offset in ZULIP_RUST_PRESENCE_WRITE_CONFIG")
    }
}

#[derive(Clone, Copy)]
pub(super) struct Update {
    active: bool,
    pub new_user_input: bool,
    pub selection: Option<Selection>,
}

pub(super) enum Outcome {
    MissingActor,
    Bot,
    Accepted(Option<Notice>),
}

pub(super) struct Notice {
    email: String,
    active: SystemTime,
    connected: SystemTime,
}

impl Notice {
    pub fn event(&self, user: i32, policy: &PresenceWritePolicy) -> Option<Value> {
        let active = instant(self.active)?;
        let connected = instant(self.connected)?;
        let legacy = legacy_presence(active, connected, policy.legacy_offset_seconds)?;
        let server_timestamp = UNIX_EPOCH.elapsed().ok()?.as_secs_f64();
        Some(json!({
            "type": "presence",
            "user_id": user,
            "email": self.email,
            "server_timestamp": server_timestamp,
            "legacy_presence": {"website": {
                "client": "website",
                "status": if legacy.is_active { "active" } else { "idle" },
                "timestamp": legacy.timestamp,
                "pushable": false,
            }},
            "modern_presence": {
                "active_timestamp": active.timestamp(),
                "idle_timestamp": connected.timestamp(),
            },
        }))
    }
}

fn instant(value: SystemTime) -> Option<UtcInstant> {
    let micros = match value.duration_since(UNIX_EPOCH) {
        Ok(duration) => i64::try_from(duration.as_micros()).ok()?,
        Err(error) => -i64::try_from(error.duration().as_micros()).ok()?,
    };
    UtcInstant::from_epoch_microseconds(micros)
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let location = if browser {
        "@zulip_django_presence_write_web"
    } else {
        "@zulip_django_presence_write_api"
    };
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", location)],
    )
        .into_response()
}

pub(super) async fn form(request: Request) -> Option<Form> {
    let mut types = request.headers().get_all(header::CONTENT_TYPE).iter();
    let content_type = types.next()?.to_str().ok()?;
    let supported = content_type.eq_ignore_ascii_case("application/x-www-form-urlencoded")
        || content_type
            .split_once(';')
            .is_some_and(|(mime, parameter)| {
                mime.trim()
                    .eq_ignore_ascii_case("application/x-www-form-urlencoded")
                    && parameter.trim().eq_ignore_ascii_case("charset=utf-8")
            });
    if !supported
        || types.next().is_some()
        || request.headers().contains_key(header::CONTENT_ENCODING)
    {
        return None;
    }
    Form::parse(request).await.ok()
}

fn past_threshold(now: SystemTime, previous: Option<SystemTime>, seconds: u64) -> bool {
    let elapsed = match previous {
        Some(value) => now.duration_since(value).ok(),
        // Django treats a never-connected client as one day old.
        None => Some(Duration::from_secs(86_400)),
    };
    elapsed.is_some_and(|elapsed| elapsed > Duration::from_secs(seconds))
}

impl Update {
    pub fn from_form(form: &Form) -> Option<Self> {
        if form.post_value("method").is_some() {
            return None;
        }
        let ping_only = form.json_bool("ping_only").ok()?.unwrap_or(false);
        let new_user_input = form.json_bool("new_user_input").ok()?.unwrap_or(false);
        let slim = form.json_bool("slim_presence").ok()?.unwrap_or(false);
        let cursor = form
            .value("last_update_id")
            .map(serde_json::from_str::<i64>)
            .transpose()
            .ok()?;
        let history_days = form
            .value("history_limit_days")
            .map(serde_json::from_str::<i32>)
            .transpose()
            .ok()?;
        if history_days.is_some_and(|days| !(-100_000..=100_000).contains(&days)) {
            return None;
        }
        let active = match form.value("status")? {
            "active" => true,
            "idle" => false,
            _ => return None,
        };
        let selection = (!ping_only).then_some(Selection {
            slim: slim || cursor.is_some(),
            cursor,
            history_days,
        });
        Some(Self {
            active,
            new_user_input,
            selection,
        })
    }

    pub async fn apply(
        &self,
        transaction: &Transaction<'_>,
        policy: &PresenceWritePolicy,
        user: i32,
        realm: i32,
        now: SystemTime,
        desktop: bool,
    ) -> Result<Outcome, Error> {
        let actor = transaction
            .query_opt(
                "SELECT u.bot_type, u.presence_enabled, u.email, u.date_joined
             FROM zulip.zerver_userprofile AS u JOIN zulip.zerver_realm AS r ON r.id = u.realm_id
             WHERE u.id = $1 AND r.id = $2 AND u.is_active AND NOT r.deactivated",
                &[&user, &realm],
            )
            .await?;
        let Some(actor) = actor else {
            return Ok(Outcome::MissingActor);
        };
        if actor.try_get::<_, Option<i16>>("bot_type")?.is_some() {
            return Ok(Outcome::Bot);
        }
        if !actor.try_get::<_, bool>("presence_enabled")? {
            return Ok(Outcome::Accepted(None));
        }
        if desktop {
            transaction
                .execute(
                    "INSERT INTO zulip.zerver_client (name) VALUES ('website')
                 ON CONFLICT (name) DO NOTHING",
                    &[],
                )
                .await?;
        }
        let previous = transaction
            .query_opt(
                "SELECT last_active_time, last_connected_time FROM zulip.zerver_userpresence
             WHERE user_profile_id = $1 FOR NO KEY UPDATE",
                &[&user],
            )
            .await?;
        let creating = previous.is_none();
        let (old_active, old_connected) = match previous {
            Some(row) => (row.try_get(0)?, row.try_get(1)?),
            None => (None, None),
        };
        let active_changed =
            self.active && (creating || past_threshold(now, old_active, policy.min_update_seconds));
        let connected_changed = creating
            || past_threshold(now, old_connected, policy.min_update_seconds)
            || (active_changed && old_connected.is_none_or(|value| now > value));
        let active = if active_changed {
            Some(now)
        } else {
            old_active
        };
        let connected = if connected_changed {
            Some(now)
        } else {
            old_connected
        };
        if creating || active_changed || connected_changed {
            // Update the hot sequence only after locking and preparing the user's row.
            let query = if creating {
                "WITH next_id AS (
                    UPDATE zulip.zerver_presencesequence SET last_update_id = last_update_id + 1
                    WHERE realm_id = $1 RETURNING last_update_id
                 )
                 INSERT INTO zulip.zerver_userpresence
                     (realm_id, user_profile_id, last_active_time, last_connected_time, last_update_id)
                 VALUES ($1, $2, $3, $4, (SELECT last_update_id FROM next_id))
                 ON CONFLICT (user_profile_id) DO NOTHING"
            } else {
                "WITH next_id AS (
                    UPDATE zulip.zerver_presencesequence SET last_update_id = last_update_id + 1
                    WHERE realm_id = $1 RETURNING last_update_id
                 )
                 UPDATE zulip.zerver_userpresence
                 SET last_active_time = $3, last_connected_time = $4,
                     last_update_id = (SELECT last_update_id FROM next_id)
                 WHERE user_profile_id = $2"
            };
            if transaction
                .execute(query, &[&realm, &user, &active, &connected])
                .await?
                == 0
            {
                return Ok(Outcome::Accepted(None));
            }
        }
        let became_online =
            self.active && past_threshold(now, old_active, policy.online_after_seconds);
        if !(creating || became_online) {
            return Ok(Outcome::Accepted(None));
        }
        let joined = actor.try_get("date_joined")?;
        Ok(Outcome::Accepted(Some(Notice {
            email: actor.try_get("email")?,
            active: active.unwrap_or(joined),
            connected: connected.unwrap_or(joined),
        })))
    }
}
