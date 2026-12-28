use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use tokio_postgres::{Client, Error, GenericClient, Row};

use super::{
    own_profile::ProfileReadRehearsal,
    peer_profile_card::{AvatarInput, AvatarResult, resolve_runtime_avatar},
};

pub(super) const PATH: &str = "/api/v1/bots";
pub(super) const SESSION_PATH: &str = "/json/bots";
pub(super) const KEY_PATH: &str = "/api/v1/bots/{id}/api_key";
pub(super) const SESSION_KEY_PATH: &str = "/json/bots/{id}/api_key";

pub(super) enum Outcome {
    MissingActor,
    Guest,
    Bot,
    MissingBot,
    Restricted,
    OwnerRequired,
    Delegate,
    List(Vec<Value>),
    Key(String),
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let location = if browser {
        "@zulip_django_bot_reads_web"
    } else {
        "@zulip_django_bot_reads_api"
    };
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", location)],
    )
        .into_response()
}

fn actor_rejection(row: &Row) -> Result<Option<Outcome>, Error> {
    Ok(if row.try_get::<_, i16>("role")? == 600 {
        Some(Outcome::Guest)
    } else if row.try_get::<_, Option<i16>>("bot_type")?.is_some() {
        Some(Outcome::Bot)
    } else {
        None
    })
}

pub(super) async fn list(
    database: &Client,
    actor: i32,
    realm: i32,
    avatars: Option<&ProfileReadRehearsal>,
) -> Result<Outcome, Error> {
    let rows = database
        .query(
            "SELECT actor.role, actor.bot_type, bot.id, bot.realm_id AS bot_realm,
                bot.email, bot.delivery_email, bot.full_name,
                CASE WHEN bot.realm_id = actor.realm_id THEN bot.api_key END AS api_key,
                bot.avatar_source, bot.avatar_version, bot.default_all_public_streams,
                sending.name AS sending_name, registering.name AS registering_name
         FROM zulip.zerver_userprofile AS actor
         LEFT JOIN zulip.zerver_userprofile AS bot
           ON bot.bot_owner_id = actor.id
           AND bot.is_bot AND bot.is_active AND actor.bot_type IS NULL AND actor.role <> 600
         LEFT JOIN zulip.zerver_stream AS sending ON sending.id = bot.default_sending_stream_id
         LEFT JOIN zulip.zerver_stream AS registering
           ON registering.id = bot.default_events_register_stream_id
         WHERE actor.id = $1 AND actor.realm_id = $2 AND actor.is_active
         ORDER BY bot.date_joined",
            &[&actor, &realm],
        )
        .await?;
    let Some(first) = rows.first() else {
        return Ok(Outcome::MissingActor);
    };
    if let Some(rejection) = actor_rejection(first)? {
        return Ok(rejection);
    }
    let mut bots = Vec::new();
    for row in &rows {
        let Some(id) = row.try_get::<_, Option<i32>>("id")? else {
            continue;
        };
        if row.try_get::<_, i32>("bot_realm")? != realm {
            return Ok(Outcome::Delegate);
        }
        let Some(avatars) = avatars else {
            return Ok(Outcome::Delegate);
        };
        let input = AvatarInput {
            id,
            realm,
            source: row.try_get("avatar_source")?,
            version: row.try_get("avatar_version")?,
            delivery_email: row.try_get("delivery_email")?,
            may_use_client_gravatar: false,
        };
        let Some(AvatarResult::ServerUrl(avatar_url)) = resolve_runtime_avatar(input, avatars)
        else {
            return Ok(Outcome::Delegate);
        };
        bots.push(json!({
            "username": row.try_get::<_, &str>("email")?,
            "full_name": row.try_get::<_, &str>("full_name")?,
            "api_key": row.try_get::<_, &str>("api_key")?,
            "avatar_url": avatar_url,
            "default_sending_stream": row.try_get::<_, Option<&str>>("sending_name")?,
            "default_events_register_stream": row.try_get::<_, Option<&str>>("registering_name")?,
            "default_all_public_streams": row.try_get::<_, bool>("default_all_public_streams")?,
        }));
    }
    Ok(Outcome::List(bots))
}

pub(super) async fn key(
    database: &(impl GenericClient + Sync),
    actor: i32,
    realm: i32,
    bot: Option<i32>,
) -> Result<Outcome, Error> {
    let row = database
        .query_opt(
            "SELECT actor.role, actor.bot_type, bot.id, bot.can_create_users,
                (actor.role IN (100, 200) OR actor.id = bot.bot_owner_id) AS authorized,
                CASE WHEN actor.bot_type IS NULL AND actor.role <> 600
                          AND (actor.role IN (100, 200) OR actor.id = bot.bot_owner_id)
                          AND (NOT bot.can_create_users OR actor.role = 100)
                     THEN bot.api_key END AS api_key
         FROM zulip.zerver_userprofile AS actor
         LEFT JOIN zulip.zerver_userprofile AS bot
           ON bot.id = $3 AND bot.realm_id = actor.realm_id AND bot.is_bot
         WHERE actor.id = $1 AND actor.realm_id = $2 AND actor.is_active",
            &[&actor, &realm, &bot],
        )
        .await?;
    let Some(row) = row else {
        return Ok(Outcome::MissingActor);
    };
    if let Some(rejection) = actor_rejection(&row)? {
        return Ok(rejection);
    }
    if row.try_get::<_, Option<i32>>("id")?.is_none() {
        return Ok(Outcome::MissingBot);
    }
    if !row
        .try_get::<_, Option<bool>>("authorized")?
        .unwrap_or(false)
    {
        return Ok(Outcome::Restricted);
    }
    if row.try_get::<_, bool>("can_create_users")? && row.try_get::<_, i16>("role")? != 100 {
        return Ok(Outcome::OwnerRequired);
    }
    Ok(Outcome::Key(row.try_get("api_key")?))
}
