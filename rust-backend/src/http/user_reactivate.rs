use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use tokio_postgres::{Error, Row, Transaction};

use super::{
    api_key_write::CacheManifest, realm_write::RealmWrite, user_settings_write::UserCache,
    visible_target,
};

pub(super) const PATH: &str = "/api/v1/users/{id}/reactivate";
pub(super) const SESSION_PATH: &str = "/json/users/{id}/reactivate";

pub(super) struct Prepared<'a> {
    pub transaction: Transaction<'a>,
    pub cache: UserCache,
    pub events: Vec<(Vec<i32>, Value)>,
}

pub(super) struct ReactivatedUser {
    pub cache: UserCache,
    pub events: Vec<(Vec<i32>, Value)>,
}

pub(super) async fn prepare<'tx>(
    transaction: Transaction<'tx>,
    actor: i32,
    realm: i32,
    target: i32,
    manifest: &CacheManifest,
) -> Result<Option<Prepared<'tx>>, Error> {
    let write = RealmWrite::lock(transaction, actor, realm).await?;
    if !write.is_administrator() {
        return Ok(None);
    }
    let Some(update) = apply(&write.transaction, realm, Some(actor), target, manifest).await?
    else {
        return Ok(None);
    };
    Ok(Some(Prepared {
        transaction: write.transaction,
        cache: update.cache,
        events: update.events,
    }))
}

pub(super) async fn apply(
    tx: &Transaction<'_>,
    realm: i32,
    actor: Option<i32>,
    target: i32,
    manifest: &CacheManifest,
) -> Result<Option<ReactivatedUser>, Error> {
    let Some(row) = tx.query_opt(
        "SELECT u.email,u.delivery_email,u.api_key,u.allow_private_data_export,
                r.workplace_users_group_id,g.name AS workplace_role,
                p.name='role:everyone' AS public_profiles
         FROM zulip.zerver_userprofile u
         JOIN zulip.zerver_realm r ON u.realm_id=r.id
         JOIN zulip.zerver_namedusergroup p ON p.usergroup_ptr_id=r.can_access_all_users_group_id
           AND p.realm_id=r.id AND p.is_system_group
         LEFT JOIN zulip.zerver_namedusergroup g ON g.usergroup_ptr_id=r.workplace_users_group_id
           AND g.realm_id=r.id AND g.is_system_group
         WHERE u.id=$1 AND r.id=$2 AND NOT u.is_active AND NOT u.is_bot AND NOT u.is_deleted AND NOT u.is_mirror_dummy
         FOR NO KEY UPDATE OF u",
        &[&target, &realm],
    ).await? else { return Ok(None); };
    let groups: Vec<(i64, bool)> = tx
        .query(
            "SELECT m.user_group_id,n.usergroup_ptr_id IS NOT NULL AS named
         FROM zulip.zerver_usergroupmembership m
         LEFT JOIN zulip.zerver_namedusergroup n ON n.usergroup_ptr_id=m.user_group_id
         WHERE m.user_profile_id=$1 ORDER BY m.user_group_id",
            &[&target],
        )
        .await?
        .iter()
        .map(|row| Ok((row.try_get(0)?, row.try_get(1)?)))
        .collect::<Result<_, Error>>()?;
    if groups.iter().any(|(_, named)| !named) {
        return Ok(None);
    }
    let channels = channels(tx, realm, target).await?;
    if channels.iter().any(|channel| {
        channel.get::<_, bool>("invite_only") && !channel.get::<_, bool>("deactivated")
    }) {
        return Ok(None);
    }

    let change = LifecycleChange::Reactivate;
    set_active(tx, target, &channels, change).await?;
    record_audit(tx, realm, actor, target, &row, change).await?;
    let viewer_ids =
        visible_target::event_viewers(tx, realm, target, row.try_get("public_profiles")?).await?;
    let active_users = active_users(tx, realm).await?;
    let everyone = active_users
        .iter()
        .map(|user| user.get::<_, i32>("id"))
        .collect::<Vec<_>>();
    let administrators = active_users
        .iter()
        .filter(|user| {
            !user.get::<_, bool>("is_bot") && matches!(user.get::<_, i16>("role"), 100 | 200)
        })
        .map(|user| user.get::<_, i32>("id"))
        .collect();
    let consented: bool = row.try_get("allow_private_data_export")?;
    let mut events = vec![
        (
            viewer_ids,
            json!({"type":"realm_user","op":"update","person":{"user_id":target,"is_active":true}}),
        ),
        (
            administrators,
            json!({"type":"realm_export_consent","user_id":target,"consented":consented}),
        ),
    ];
    events.extend(peer_events(tx, target, &channels, &active_users, change).await?);
    for (group, _) in groups {
        events.push((
            everyone.clone(),
            json!({"type":"user_group","op":"add_members","group_id":group,"user_ids":[target]}),
        ));
    }
    let email: &str = row.try_get("email")?;
    if manifest.is_cross_realm_bot(email) {
        return Ok(None);
    }
    let keys = profile_keys(
        target,
        realm,
        email,
        row.try_get("delivery_email")?,
        row.try_get("api_key")?,
    );
    Ok(Some(ReactivatedUser {
        cache: UserCache::from_keys(keys),
        events,
    }))
}

#[derive(Clone, Copy)]
pub(super) enum LifecycleChange {
    Reactivate,
    Deactivate,
}

impl LifecycleChange {
    fn active(self) -> bool {
        matches!(self, Self::Reactivate)
    }

    fn delta(self) -> i32 {
        if self.active() { 1 } else { -1 }
    }

    fn audit(self) -> i16 {
        if self.active() { 104 } else { 103 }
    }

    fn peer_operation(self) -> &'static str {
        if self.active() {
            "peer_add"
        } else {
            "peer_remove"
        }
    }
}

pub(super) async fn channels(
    tx: &Transaction<'_>,
    realm: i32,
    target: i32,
) -> Result<Vec<Row>, Error> {
    tx.query(
        "SELECT s.id,s.invite_only,s.is_web_public,s.deactivated,s.recipient_id,s.subscriber_count
         FROM zulip.zerver_stream s
         JOIN zulip.zerver_subscription sub ON sub.recipient_id=s.recipient_id
           AND sub.user_profile_id=$1 AND sub.active
         WHERE s.realm_id=$2 ORDER BY s.id FOR NO KEY UPDATE OF s",
        &[&target, &realm],
    )
    .await
}

pub(super) async fn set_active(
    tx: &Transaction<'_>,
    target: i32,
    channels: &[Row],
    change: LifecycleChange,
) -> Result<(), Error> {
    tx.execute(
        "UPDATE zulip.zerver_userprofile SET is_active=$2 WHERE id=$1",
        &[&target, &change.active()],
    )
    .await?;
    tx.execute(
        "UPDATE zulip.zerver_subscription SET is_user_active=$2 WHERE user_profile_id=$1",
        &[&target, &change.active()],
    )
    .await?;
    let channel_ids: Vec<i64> = channels
        .iter()
        .map(|channel| channel.try_get("id"))
        .collect::<Result<_, _>>()?;
    tx.execute(
        "UPDATE zulip.zerver_stream SET subscriber_count=subscriber_count+$2 WHERE id=ANY($1)",
        &[&channel_ids, &change.delta()],
    )
    .await?;
    Ok(())
}

pub(super) async fn record_audit(
    tx: &Transaction<'_>,
    realm: i32,
    actor: Option<i32>,
    target: i32,
    row: &Row,
    change: LifecycleChange,
) -> Result<(), Error> {
    let roles = json!({"10":role_count_for_realm(tx, realm, row).await?});
    tx.execute(
        "INSERT INTO zulip.zerver_realmauditlog
            (realm_id,acting_user_id,event_type,event_time,extra_data,backfilled,modified_user_id)
         VALUES ($1,$2,$5,clock_timestamp(),CAST($3 AS text)::jsonb,false,$4)",
        &[&realm, &actor, &roles.to_string(), &target, &change.audit()],
    )
    .await?;
    Ok(())
}

pub(super) async fn role_count(write: &RealmWrite<'_>, row: &Row) -> Result<Value, Error> {
    role_count_for_realm(&write.transaction, write.realm, row).await
}

pub(super) async fn role_count_for_realm(
    tx: &Transaction<'_>,
    realm: i32,
    row: &Row,
) -> Result<Value, Error> {
    count_roles_by_workplace(
        tx,
        realm,
        row.try_get("workplace_role")?,
        row.try_get("workplace_users_group_id")?,
    )
    .await
}

pub(super) async fn count_roles_by_workplace(
    tx: &Transaction<'_>,
    realm: i32,
    workplace_role: Option<&str>,
    workplace_group: i64,
) -> Result<Value, Error> {
    let roles = tx
        .query_one(
            "SELECT count(*) FILTER (WHERE NOT is_bot AND role=100),
                count(*) FILTER (WHERE NOT is_bot AND role=200),
                count(*) FILTER (WHERE NOT is_bot AND role=300),
                count(*) FILTER (WHERE NOT is_bot AND role=400),
                count(*) FILTER (WHERE NOT is_bot AND role=600),
                count(*) FILTER (WHERE is_bot)
         FROM zulip.zerver_userprofile WHERE realm_id=$1 AND is_active",
            &[&realm],
        )
        .await?;
    let owners: i64 = roles.try_get(0)?;
    let admins: i64 = roles.try_get(1)?;
    let moderators: i64 = roles.try_get(2)?;
    let members: i64 = roles.try_get(3)?;
    let guests: i64 = roles.try_get(4)?;
    let total = owners + admins + moderators + members + guests;
    let workplace = match workplace_role {
        Some("role:nobody") => 0,
        Some("role:owners") => owners,
        Some("role:administrators") => owners + admins,
        Some("role:moderators") => owners + admins + moderators,
        Some("role:members") => total - guests,
        Some("role:everyone" | "role:internet") => total,
        _ => tx
            .query_one(
                "WITH RECURSIVE groups(id) AS (
                SELECT $1::bigint
                UNION
                SELECT m.subgroup_id FROM zulip.zerver_groupgroupmembership m
                JOIN groups g ON g.id=m.supergroup_id
             )
             SELECT count(DISTINCT u.id) FROM groups
                JOIN zulip.zerver_usergroupmembership m ON m.user_group_id=groups.id
                JOIN zulip.zerver_userprofile u ON u.id=m.user_profile_id
             WHERE NOT u.is_bot AND u.is_active",
                &[&workplace_group],
            )
            .await?
            .try_get(0)?,
    };
    Ok(json!({
        "11":{"100":owners,"200":admins,"300":moderators,"400":members,"600":guests,
            "workplace_users":workplace,"non_workplace_users":total-workplace},
        "12":roles.try_get::<_, i64>(5)?,
    }))
}

pub(super) async fn active_users(tx: &Transaction<'_>, realm: i32) -> Result<Vec<Row>, Error> {
    tx.query(
        "SELECT id,role,is_bot FROM zulip.zerver_userprofile WHERE realm_id=$1 AND is_active ORDER BY id",
        &[&realm],
    ).await
}

pub(super) async fn peer_events(
    tx: &Transaction<'_>,
    target: i32,
    channels: &[Row],
    active_users: &[Row],
    change: LifecycleChange,
) -> Result<Vec<(Vec<i32>, Value)>, Error> {
    let mut events = Vec::new();
    let non_guests = active_users
        .iter()
        .filter(|u| u.get::<_, i16>("role") != 600 && u.get::<_, i32>("id") != target)
        .map(|u| u.get::<_, i32>("id"))
        .collect::<Vec<_>>();
    let mut web_public = Vec::new();
    let mut public_non_guest = Vec::new();
    for channel in channels
        .iter()
        .filter(|channel| !change.active() || !channel.get::<_, bool>("deactivated"))
    {
        let id: i64 = channel.try_get("id")?;
        if channel.try_get::<_, bool>("is_web_public")? {
            web_public.push(id);
            continue;
        }
        let guests = tx.query(
            "SELECT u.id FROM zulip.zerver_subscription s JOIN zulip.zerver_userprofile u ON u.id=s.user_profile_id
             WHERE s.recipient_id=$1 AND s.active AND s.is_user_active AND u.role=600 ORDER BY u.id",
            &[&channel.try_get::<_, i32>("recipient_id")?],
        ).await?;
        if guests.is_empty() {
            public_non_guest.push(id);
        } else {
            let mut peers = non_guests.clone();
            peers.extend(
                guests
                    .iter()
                    .map(|guest| guest.get::<_, i32>(0))
                    .filter(|&guest| guest != target),
            );
            peers.sort_unstable();
            events.push((peers, peer_event(change, target, vec![id])));
        }
    }
    if !web_public.is_empty() {
        events.push((
            active_users
                .iter()
                .map(|u| u.get::<_, i32>("id"))
                .filter(|&id| id != target)
                .collect(),
            peer_event(change, target, web_public),
        ));
    }
    if !public_non_guest.is_empty() {
        events.push((non_guests, peer_event(change, target, public_non_guest)));
    }
    Ok(events)
}

pub(super) fn profile_keys(
    target: i32,
    realm: i32,
    email: &str,
    delivery: &str,
    api_key: &str,
) -> Vec<String> {
    let mut keys = UserCache::profile_keys(target, realm, email, delivery, api_key);
    keys.extend([
        format!("realm_user_dicts:{realm}"),
        format!("active_user_ids:{realm}"),
        format!("active_guest_user_ids:{realm}"),
        format!("active_non_guest_user_ids:{realm}"),
        format!("realm_alert_words:{realm}"),
        format!("realm_alert_words_automaton:{realm}"),
    ]);
    keys
}

fn peer_event(change: LifecycleChange, target: i32, streams: Vec<i64>) -> Value {
    json!({"type":"subscription","op":change.peer_operation(),"user_ids":[target],"stream_ids":streams})
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let location = if browser {
        "@zulip_django_user_reactivate_web"
    } else {
        "@zulip_django_user_reactivate_api"
    };
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", location)],
    )
        .into_response()
}
