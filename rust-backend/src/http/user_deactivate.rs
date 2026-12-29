use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use tokio_postgres::{Error, GenericClient, Row, Transaction};

use super::{
    api_key_write::CacheManifest,
    realm_write::RealmWrite,
    session::Sessions,
    user_reactivate::{self, LifecycleChange},
    user_settings_write::UserCache,
};

pub(super) const USER_PATH: &str = "/api/v1/users/{id}";
pub(super) const USER_SESSION_PATH: &str = "/json/users/{id}";
pub(super) const OWN_PATH: &str = "/api/v1/users/me";
pub(super) const OWN_SESSION_PATH: &str = "/json/users/me";
pub(super) const BOT_PATH: &str = "/api/v1/bots/{id}";
pub(super) const BOT_SESSION_PATH: &str = "/json/bots/{id}";

#[derive(Clone, Copy)]
pub(super) enum Target {
    User(i32),
    Own,
    Bot(i32),
}

impl Target {
    pub fn activity_name(self) -> &'static str {
        match self {
            Self::User(_) => "deactivate_user_backend",
            Self::Own => "deactivate_user_own_backend",
            Self::Bot(_) => "deactivate_bot_backend",
        }
    }
}

pub(super) struct Prepared<'a> {
    pub transaction: Transaction<'a>,
    pub cache: UserCache,
    pub id: i32,
    pub events: Vec<(Vec<i32>, Value)>,
}

pub(super) struct DeactivatedUser {
    pub cache: UserCache,
    pub events: Vec<(Vec<i32>, Value)>,
}

pub(super) async fn prepare<'tx>(
    transaction: Transaction<'tx>,
    actor: i32,
    realm: i32,
    target: Target,
    manifest: &CacheManifest,
) -> Result<Option<Prepared<'tx>>, Error> {
    let write = RealmWrite::lock(transaction, actor, realm).await?;
    if !write.has_actor() || matches!(target, Target::User(_)) && !write.is_administrator() {
        return Ok(None);
    }
    let tx = &write.transaction;
    let id = match target {
        Target::Own => actor,
        Target::User(id) | Target::Bot(id) => id,
    };
    let is_bot = matches!(target, Target::Bot(_));
    let Some(row) = tx.query_opt(
        "SELECT u.id,u.is_bot,u.email,u.delivery_email,u.api_key,u.role,g.name AS workplace_role,
                r.workplace_users_group_id
         FROM zulip.zerver_userprofile u
         JOIN zulip.zerver_realm r ON r.id=u.realm_id
         JOIN zulip.zerver_namedusergroup p ON p.usergroup_ptr_id=r.can_access_all_users_group_id
           AND p.realm_id=r.id AND p.is_system_group
         LEFT JOIN zulip.zerver_namedusergroup g ON g.usergroup_ptr_id=r.workplace_users_group_id
           AND g.realm_id=r.id AND g.is_system_group
         WHERE u.id=$1 AND r.id=$2 AND u.is_active AND u.is_bot=$4
           AND ($4 OR p.name='role:everyone')
           AND ($5 OR NOT $4 OR u.bot_owner_id=$3)
           AND ($6 OR NOT $4 OR NOT u.can_create_users)
           AND NOT EXISTS (SELECT 1 FROM zulip.zerver_userprofile bot WHERE bot.bot_owner_id=u.id AND bot.is_bot AND bot.is_active)
         FOR NO KEY UPDATE OF u",
        &[&id,&realm,&actor,&is_bot,&write.is_administrator(),&write.is_owner()],
    ).await? else { return Ok(None); };
    if matches!(target, Target::Own)
        && tx
            .query_one(
                "SELECT count(*) FROM zulip.zerver_userprofile WHERE realm_id=$1 AND is_active",
                &[&realm],
            )
            .await?
            .try_get::<_, i64>(0)?
            <= 1
    {
        return Ok(None);
    }
    let Some(update) = apply(tx, realm, Some(actor), &row, manifest).await? else {
        return Ok(None);
    };
    Ok(Some(Prepared {
        transaction: write.transaction,
        cache: update.cache,
        id,
        events: update.events,
    }))
}

pub(super) async fn apply_managed(
    tx: &Transaction<'_>,
    realm: i32,
    id: i32,
    manifest: &CacheManifest,
) -> Result<Option<DeactivatedUser>, Error> {
    let Some(row) = tx
        .query_opt(
            "SELECT u.id,u.is_bot,u.email,u.delivery_email,u.api_key,u.role,g.name AS workplace_role,
                    r.workplace_users_group_id
             FROM zulip.zerver_userprofile u
             JOIN zulip.zerver_realm r ON r.id=u.realm_id
             JOIN zulip.zerver_namedusergroup p ON p.usergroup_ptr_id=r.can_access_all_users_group_id
               AND p.realm_id=r.id AND p.is_system_group AND p.name='role:everyone'
             LEFT JOIN zulip.zerver_namedusergroup g ON g.usergroup_ptr_id=r.workplace_users_group_id
               AND g.realm_id=r.id AND g.is_system_group
             WHERE u.id=$1 AND r.id=$2 AND u.is_active AND NOT u.is_bot
               AND NOT u.is_deleted AND NOT u.is_mirror_dummy
               AND NOT EXISTS (SELECT 1 FROM zulip.zerver_userprofile bot
                               WHERE bot.bot_owner_id=u.id AND bot.is_bot AND bot.is_active)
             FOR NO KEY UPDATE OF u",
            &[&id, &realm],
        )
        .await?
    else {
        return Ok(None);
    };
    apply(tx, realm, None, &row, manifest).await
}

async fn apply(
    tx: &Transaction<'_>,
    realm: i32,
    actor: Option<i32>,
    row: &Row,
    manifest: &CacheManifest,
) -> Result<Option<DeactivatedUser>, Error> {
    let id: i32 = row.try_get("id")?;
    let is_bot: bool = row.try_get("is_bot")?;
    let email: &str = row.try_get("email")?;
    if manifest.is_cross_realm_bot(email) {
        return Ok(None);
    }
    if row.try_get::<_, i16>("role")? == 100 {
        // Deactivation of owners involves ownership and last-owner restrictions.
        return Ok(None);
    }
    let channels = user_reactivate::channels(tx, realm, id).await?;
    if channels.iter().any(|channel| {
        channel.get::<_, bool>("invite_only") || channel.get::<_, i32>("subscriber_count") <= 0
    }) {
        return Ok(None);
    }
    let change = LifecycleChange::Deactivate;
    user_reactivate::set_active(tx, id, &channels, change).await?;
    clear_scheduled_emails(tx, id).await?;
    let revoked = tx.execute(
        "UPDATE zulip.confirmation_confirmation c SET expiry_date=statement_timestamp()
         WHERE (c.type=2 AND EXISTS (
                SELECT 1 FROM zulip.zerver_preregistrationuser i
                JOIN zulip.django_content_type t ON t.app_label='zerver' AND t.model='preregistrationuser'
                JOIN zulip.confirmation_confirmation valid ON valid.content_type_id=t.id AND valid.object_id=i.id
                WHERE i.id=c.object_id AND i.referred_by_id=$1 AND i.status NOT IN (1,2)
                  AND (valid.expiry_date IS NULL OR valid.expiry_date>=statement_timestamp())))
            OR (c.type=6 AND (c.expiry_date IS NULL OR c.expiry_date>=statement_timestamp())
                AND EXISTS (
                    SELECT 1 FROM zulip.zerver_multiuseinvite i
                    WHERE i.id=c.object_id AND i.referred_by_id=$1))",
        &[&id],
    ).await?;
    user_reactivate::record_audit(tx, realm, actor, id, row, change).await?;
    let active_users = user_reactivate::active_users(tx, realm).await?;
    let mut events = Vec::new();
    if revoked > 0 {
        let admins = active_users
            .iter()
            .filter(|u| matches!(u.get::<_, i16>("role"), 100 | 200))
            .map(|u| u.get::<_, i32>("id"))
            .collect();
        events.push((admins, json!({"type":"invites_changed"})));
    }
    events.extend(user_reactivate::peer_events(tx, id, &channels, &active_users, change).await?);
    let audience = active_users.iter().map(|u| u.get::<_, i32>("id")).collect();
    events.push((
        audience,
        json!({"type":"realm_user","op":"update","person":{"user_id":id,"is_active":false}}),
    ));
    let mut cache = user_reactivate::profile_keys(
        id,
        realm,
        email,
        row.try_get("delivery_email")?,
        row.try_get("api_key")?,
    );
    if is_bot {
        cache.push(format!("bot_dicts_in_realm:{realm}"));
    }
    Ok(Some(DeactivatedUser {
        cache: UserCache::from_keys(cache),
        events,
    }))
}

async fn clear_scheduled_emails(tx: &Transaction<'_>, id: i32) -> Result<(), Error> {
    let items: Vec<i64> = tx
        .query(
            "SELECT e.id FROM zulip.zerver_scheduledemail e WHERE EXISTS (
            SELECT 1 FROM zulip.zerver_scheduledemail_users u
            WHERE u.scheduledemail_id=e.id AND u.userprofile_id=$1)
         ORDER BY e.id FOR UPDATE",
            &[&id],
        )
        .await?
        .iter()
        .map(|row| row.try_get(0))
        .collect::<Result<_, _>>()?;
    if items.is_empty() {
        return Ok(());
    }
    tx.execute(
        "DELETE FROM zulip.zerver_scheduledemail_users WHERE scheduledemail_id=ANY($1) AND userprofile_id=$2",
        &[&items,&id],
    ).await?;
    tx.execute(
        "DELETE FROM zulip.zerver_scheduledemail e WHERE e.id=ANY($1)
         AND NOT EXISTS(SELECT 1 FROM zulip.zerver_scheduledemail_users u WHERE u.scheduledemail_id=e.id)",
        &[&items],
    ).await?;
    Ok(())
}

pub(super) async fn delete_sessions(
    database: &impl GenericClient,
    auth: &Sessions,
    manifest: &CacheManifest,
    users: &std::collections::HashSet<i32>,
    cache_key_prefix: Option<&str>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let mut after = String::new();
    loop {
        let rows = database
            .query(
                "SELECT session_key,session_data FROM zulip.django_session
             WHERE session_key > $1 ORDER BY session_key LIMIT 1000",
                &[&after],
            )
            .await?;
        let Some(last) = rows.last() else {
            break;
        };
        after = last.try_get("session_key")?;
        let mut matches = Vec::<String>::new();
        for row in &rows {
            let signed = row.try_get::<_, &str>("session_data")?;
            if auth
                .signed_user_id(signed)
                .is_some_and(|user| users.contains(&user))
            {
                matches.push(row.try_get("session_key")?);
            }
        }
        if !matches.is_empty() {
            database
                .execute(
                    "DELETE FROM zulip.django_session WHERE session_key=ANY($1)",
                    &[&matches],
                )
                .await?;
            if let Some(prefix) = cache_key_prefix {
                let keys = matches.iter().map(|key| format!("{prefix}{key}")).collect();
                manifest.invalidate(&UserCache::from_keys(keys)).await?;
            }
        }
    }
    Ok(())
}

pub(super) fn django_fallback(browser: bool, target: Target) -> Response {
    let location = match (browser, target) {
        (false, Target::User(_)) => "@zulip_django_admin_user_deactivate_api",
        (true, Target::User(_)) => "@zulip_django_admin_user_deactivate_web",
        (false, Target::Own) => "@zulip_django_own_deactivate_api",
        (true, Target::Own) => "@zulip_django_own_deactivate_web",
        (false, Target::Bot(_)) => "@zulip_django_bot_deactivate_api",
        (true, Target::Bot(_)) => "@zulip_django_bot_deactivate_web",
    };
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", location)],
    )
        .into_response()
}
