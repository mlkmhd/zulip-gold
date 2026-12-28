use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use rand::distr::{Alphanumeric, SampleString};
use std::io;
use tokio_postgres::{Error, Transaction, error::SqlState};

pub(super) use crate::user_profile_cache::Manifest as CacheManifest;

use super::{bot_reads, realm_write::RealmWrite, user_settings_write::UserCache};

pub(super) const OWN_PATH: &str = "/api/v1/users/me/api_key/regenerate";
pub(super) const BOT_PATH: &str = "/api/v1/bots/{id}/api_key/regenerate";
pub(super) const BOT_SESSION_PATH: &str = "/json/bots/{id}/api_key/regenerate";
pub(super) const QUEUE: &str = "deferred_work";

impl CacheManifest {
    pub(super) async fn realm_profiles(
        &self,
        transaction: &Transaction<'_>,
        realm: i32,
    ) -> Result<Option<(UserCache, Vec<i32>)>, Error> {
        let rows = transaction
            .query(
                "SELECT id,email,delivery_email,api_key,is_bot FROM zulip.zerver_userprofile
             WHERE realm_id=$1 AND is_active ORDER BY id",
                &[&realm],
            )
            .await?;
        let mut keys = Vec::with_capacity(rows.len() * 5);
        let mut recipients = Vec::with_capacity(rows.len());
        for row in rows {
            let id: i32 = row.try_get("id")?;
            let email: &str = row.try_get("email")?;
            if row.try_get::<_, bool>("is_bot")? && self.is_cross_realm_bot(email) {
                return Ok(None);
            }
            keys.extend(UserCache::profile_keys(
                id,
                realm,
                email,
                row.try_get("delivery_email")?,
                row.try_get("api_key")?,
            ));
            recipients.push(id);
        }
        Ok(Some((UserCache::from_keys(keys), recipients)))
    }

    pub(super) async fn invalidate(&self, cache: &UserCache) -> io::Result<()> {
        self.invalidate_suffixes(&cache.keys).await
    }
}

#[derive(Clone, Copy)]
pub(super) enum Target {
    Own,
    Bot(Option<i32>),
}

impl Target {
    pub fn activity_name(self) -> &'static str {
        match self {
            Self::Own => "regenerate_api_key",
            Self::Bot(_) => "regenerate_bot_api_key",
        }
    }

    pub(super) async fn prepare<'a>(
        self,
        transaction: Transaction<'a>,
        actor: i32,
        realm: i32,
        cache_manifest: &CacheManifest,
        native: bool,
    ) -> Result<Preparation<'a>, Error> {
        let write = RealmWrite::lock(transaction, actor, realm).await?;
        if !write.has_actor() {
            return Ok(if native {
                Preparation::Rejected(bot_reads::Outcome::MissingActor)
            } else {
                Preparation::Delegate
            });
        }
        let tx = &write.transaction;
        let target = match self {
            Self::Own => Some(actor),
            Self::Bot(id) => id,
        };
        let Some(row) = tx
            .query_opt(
                "SELECT target.email, target.delivery_email, target.api_key, target.is_bot
             FROM zulip.zerver_userprofile target
             JOIN zulip.zerver_userprofile actor ON actor.id=$3 AND actor.realm_id=$2
             WHERE target.id=$1 AND target.realm_id=$2
               AND (NOT $4 OR (target.is_bot AND actor.role<>600 AND actor.bot_type IS NULL
                    AND (actor.role IN (100, 200) OR target.bot_owner_id=actor.id)
                    AND (NOT target.can_create_users OR actor.role=100)))
             FOR NO KEY UPDATE OF target",
                &[&target, &realm, &actor, &matches!(self, Self::Bot(_))],
            )
            .await?
        else {
            if native && let Self::Bot(id) = self {
                let outcome = bot_reads::key(tx, actor, realm, id).await?;
                return Ok(Preparation::Rejected(outcome));
            }
            return Ok(Preparation::Delegate);
        };
        let target = target.expect("locked rotation target has a user ID");
        let email: &str = row.try_get("email")?;
        let delivery: &str = row.try_get("delivery_email")?;
        let is_bot: bool = row.try_get("is_bot")?;
        if is_bot && cache_manifest.is_cross_realm_bot(email) {
            return Ok(if native {
                Preparation::Rejected(bot_reads::Outcome::Restricted)
            } else {
                Preparation::Delegate
            });
        }
        let old_key: &str = row.try_get("api_key")?;
        let api_key = Alphanumeric.sample_string(&mut rand::rng(), 32);
        if api_key == old_key {
            return Ok(Preparation::Delegate);
        }
        let cache =
            UserCache::for_key_rotation(target, realm, email, delivery, old_key, &api_key, is_bot);
        match tx
            .execute(
                "UPDATE zulip.zerver_userprofile SET api_key=$1 WHERE id=$2",
                &[&api_key, &target],
            )
            .await
        {
            Ok(_) => {}
            Err(error) if error.code() == Some(&SqlState::UNIQUE_VIOLATION) => {
                return Ok(Preparation::Delegate);
            }
            Err(error) => return Err(error),
        }
        tx.execute(
            "DELETE FROM zulip.zerver_device WHERE user_id=$1",
            &[&target],
        )
        .await?;
        if native {
            tx.execute(
                "DELETE FROM zulip.zerver_pushdevicetoken WHERE user_id=$1",
                &[&target],
            )
            .await?;
        }
        tx.execute(
            "INSERT INTO zulip.zerver_realmauditlog
                (realm_id, acting_user_id, event_type, event_time, extra_data, backfilled, modified_user_id)
             VALUES ($1, $2, 127, clock_timestamp(), '{}'::jsonb, false, $3)",
            &[&realm, &actor, &target],
        ).await?;
        Ok(Preparation::Ready(Prepared {
            transaction: write.transaction,
            cache,
            api_key,
            deferred_cleanup_user: (!native).then_some(target),
        }))
    }
}

pub(super) enum Preparation<'a> {
    Ready(Prepared<'a>),
    Rejected(bot_reads::Outcome),
    Delegate,
}

pub(super) struct Prepared<'a> {
    pub transaction: Transaction<'a>,
    pub cache: UserCache,
    pub api_key: String,
    pub deferred_cleanup_user: Option<i32>,
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let location = if browser {
        "@zulip_django_api_key_write_web"
    } else {
        "@zulip_django_api_key_write_api"
    };
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", location)],
    )
        .into_response()
}
