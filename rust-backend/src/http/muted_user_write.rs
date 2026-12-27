use std::time::SystemTime;

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use tokio_postgres::{Error, GenericClient, Transaction};

use super::message_read_write::{self, Delivery};

pub(super) const PATH: &str = "/api/v1/users/me/muted_users/{id}";
pub(super) const SESSION_PATH: &str = "/json/users/me/muted_users/{id}";

#[derive(Clone, Copy)]
pub(super) struct Change {
    pub target: i32,
    pub mute: bool,
}

pub(super) enum Outcome {
    MissingUser,
    SelfMute,
    AlreadyMuted,
    NotMuted,
    Updated {
        event: Value,
        read: Option<Delivery>,
    },
}

pub(super) async fn list(database: &impl GenericClient, user: i32) -> Result<Value, Error> {
    let row = database
        .query_one(
            "SELECT COALESCE(jsonb_agg(jsonb_build_object(
            'id', muted_user_id, 'timestamp', trunc(extract(epoch FROM date_muted))::bigint
         ) ORDER BY id), '[]')::text
         FROM zulip.zerver_muteduser WHERE user_profile_id = $1",
            &[&user],
        )
        .await?;
    Ok(serde_json::from_str(row.try_get(0)?).expect("database formatted muted users"))
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let location = if browser {
        "@zulip_django_muted_user_web"
    } else {
        "@zulip_django_muted_user_api"
    };
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", location)],
    )
        .into_response()
}

impl Change {
    pub fn activity_name(self) -> &'static str {
        if self.mute {
            "mute_user"
        } else {
            "unmute_user"
        }
    }

    pub async fn eligible(
        self,
        database: &impl GenericClient,
        user: i32,
        realm: i32,
    ) -> Result<bool, Error> {
        database
            .query_one(
                "SELECT EXISTS (
                    SELECT 1 FROM zulip.zerver_userprofile AS actor
                    JOIN zulip.zerver_userprofile AS target ON target.realm_id = actor.realm_id
                    WHERE actor.id = $1 AND actor.realm_id = $2 AND actor.is_active
                      AND actor.role <> 600 AND target.id = $3
                )",
                &[&user, &realm, &self.target],
            )
            .await?
            .try_get(0)
    }

    pub async fn apply(
        self,
        transaction: &Transaction<'_>,
        user: i32,
        realm: i32,
    ) -> Result<Outcome, Error> {
        if self.mute && user == self.target {
            return Ok(Outcome::SelfMute);
        }
        let actor = transaction
            .query_opt(
                "SELECT id FROM zulip.zerver_userprofile
                 WHERE id = $1 AND realm_id = $2 AND is_active AND role <> 600
                 FOR NO KEY UPDATE",
                &[&user, &realm],
            )
            .await?;
        if actor.is_none() || !self.eligible(transaction, user, realm).await? {
            return Ok(Outcome::MissingUser);
        }
        let at: SystemTime = transaction
            .query_one("SELECT clock_timestamp()", &[])
            .await?
            .try_get(0)?;
        let mut read = None;
        let (audit, extra) = if self.mute {
            let inserted = transaction
                .execute(
                    "INSERT INTO zulip.zerver_muteduser (user_profile_id, muted_user_id, date_muted)
                     VALUES ($1, $2, $3) ON CONFLICT (user_profile_id, muted_user_id) DO NOTHING",
                    &[&user, &self.target, &at],
                )
                .await?;
            if inserted == 0 {
                return Ok(Outcome::AlreadyMuted);
            }
            let ids = transaction
                .query(
                    "SELECT own.message_id FROM zulip.zerver_usermessage AS own
                     JOIN zulip.zerver_message AS m ON m.id = own.message_id
                     WHERE own.user_profile_id = $1 AND m.realm_id = $2
                       AND m.sender_id = $3 AND (own.flags & 1) = 0
                     ORDER BY own.message_id FOR UPDATE OF own",
                    &[&user, &realm, &self.target],
                )
                .await?
                .iter()
                .map(|row| row.try_get(0))
                .collect::<Result<Vec<i32>, _>>()?;
            if !ids.is_empty() {
                read = Some(message_read_write::mark_read(transaction, user, realm, &ids).await?);
            }
            (350i16, json!({"muted_user_id": self.target}))
        } else {
            let deleted = transaction
                .execute(
                    "DELETE FROM zulip.zerver_muteduser WHERE user_profile_id = $1 AND muted_user_id = $2",
                    &[&user, &self.target],
                )
                .await?;
            if deleted == 0 {
                return Ok(Outcome::NotMuted);
            }
            (351i16, json!({"unmuted_user_id": self.target}))
        };
        let muted_users = list(transaction, user).await?;
        transaction
            .execute(
                "INSERT INTO zulip.zerver_realmauditlog
                  (realm_id, acting_user_id, modified_user_id, event_type, event_time, extra_data, backfilled)
                 VALUES ($1, $2, $2, $3, $4, $5::text::jsonb, false)",
                &[&realm, &user, &audit, &at, &extra.to_string()],
            )
            .await?;
        Ok(Outcome::Updated {
            event: json!({"type": "muted_users", "muted_users": muted_users}),
            read,
        })
    }
}
