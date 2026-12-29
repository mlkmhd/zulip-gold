use std::error::Error;

use serde_json::{Value, json};
use tokio_postgres::{Client, Error as DatabaseError, Row, Transaction};

use super::{
    ActivityConfig, activity::ActivityPublisher, channel_details::load_channel_access_event,
    channel_metadata, group_membership_write::change_direct_members,
    user_reactivate::role_count_for_realm,
};

type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;
type Events = Vec<(Vec<i32>, Value)>;

struct Channel {
    id: i64,
    recipient: Option<i32>,
    private: bool,
    web_public: bool,
    permissions: Vec<i64>,
}

impl Channel {
    fn from_row(row: Row) -> std::result::Result<Self, DatabaseError> {
        Ok(Self {
            id: row.try_get(0)?,
            recipient: row.try_get(1)?,
            private: row.try_get(2)?,
            web_public: row.try_get(3)?,
            permissions: row.try_get(4)?,
        })
    }

    async fn viewers(
        &self,
        tx: &Transaction<'_>,
        realm: i32,
    ) -> std::result::Result<Vec<i32>, DatabaseError> {
        channel_metadata::recipients(
            tx,
            realm,
            self.recipient,
            self.private,
            self.web_public,
            &self.permissions,
        )
        .await
    }
}

pub(super) async fn reconcile(database: &mut Client, broker: ActivityConfig<'_>) -> Result<()> {
    let realms = database
        .query(
            "SELECT id FROM zulip.zerver_realm
         WHERE NOT deactivated AND waiting_period_threshold <> 0 ORDER BY id",
            &[],
        )
        .await?;
    if realms.is_empty() {
        return Ok(());
    }
    let activity =
        ActivityPublisher::connect(broker, true, false, false, None, None, (false, false))
            .await
            .map_err(|error| error.to_string())?;
    for row in realms {
        let realm = row.try_get(0)?;
        let events = reconcile_realm(database, realm).await?;
        for (recipients, event) in events {
            activity.notify_event(realm, &recipients, event).await?;
        }
    }
    Ok(())
}

async fn reconcile_realm(database: &mut Client, realm: i32) -> Result<Events> {
    let tx = database.transaction().await?;
    let events = apply(&tx, realm, None).await?;
    tx.commit().await?;
    Ok(events)
}

pub(super) async fn apply(tx: &Transaction<'_>, realm: i32, actor: Option<i32>) -> Result<Events> {
    let Some(settings) = tx.query_opt(
        "SELECT full_members.usergroup_ptr_id AS full_members, members.usergroup_ptr_id AS members,
             r.waiting_period_threshold, r.workplace_users_group_id, workplace.name AS workplace_role
         FROM zulip.zerver_realm AS r
         JOIN zulip.zerver_namedusergroup AS full_members ON full_members.realm_id = r.id
             AND full_members.is_system_group AND full_members.name = 'role:fullmembers'
         JOIN zulip.zerver_namedusergroup AS members ON members.realm_id = r.id
             AND members.is_system_group AND members.name = 'role:members'
         LEFT JOIN zulip.zerver_namedusergroup AS workplace ON workplace.usergroup_ptr_id = r.workplace_users_group_id
             AND workplace.is_system_group
         WHERE r.id = $1 AND NOT r.deactivated
         FOR NO KEY UPDATE OF r",
        &[&realm],
    ).await? else { return Ok(Vec::new()); };
    let full_members: i64 = settings.try_get("full_members")?;
    let members: i64 = settings.try_get("members")?;
    let wait = settings.try_get::<_, i32>("waiting_period_threshold")?;
    let changes = tx.query_one(
        "SELECT ARRAY(
             SELECT u.id FROM zulip.zerver_usergroupmembership AS membership
             JOIN zulip.zerver_userprofile AS u ON u.id = membership.user_profile_id AND u.realm_id = $1
             WHERE membership.user_group_id = $2
               AND (u.role <> 400 OR u.date_joined > statement_timestamp() - $4::integer * INTERVAL '24 hours')
             ORDER BY u.id
         ), ARRAY(
             SELECT u.id FROM zulip.zerver_usergroupmembership AS membership
             JOIN zulip.zerver_userprofile AS u ON u.id = membership.user_profile_id AND u.realm_id = $1
             WHERE membership.user_group_id = $3
               AND u.date_joined <= statement_timestamp() - $4::integer * INTERVAL '24 hours'
               AND NOT EXISTS (
                   SELECT FROM zulip.zerver_usergroupmembership AS existing
                   WHERE existing.user_group_id = $2 AND existing.user_profile_id = u.id
               ) ORDER BY u.id
         )",
        &[&realm, &full_members, &members, &wait],
    ).await?;
    let remove: Vec<i32> = changes.try_get(0)?;
    let add: Vec<i32> = changes.try_get(1)?;
    if remove.is_empty() && add.is_empty() {
        return Ok(Vec::new());
    }
    let affected_groups: Vec<i64> = tx.query(
        "WITH RECURSIVE groups(id) AS (
             SELECT $1::bigint
             UNION SELECT relationship.supergroup_id FROM zulip.zerver_groupgroupmembership AS relationship
                   JOIN groups ON groups.id = relationship.subgroup_id
         ) SELECT id FROM groups",
        &[&full_members],
    ).await?.iter().map(|row| row.try_get(0)).collect::<std::result::Result<_, _>>()?;
    let workplace: i64 = settings.try_get("workplace_users_group_id")?;
    let channels = tx.query(
        "SELECT id, recipient_id, invite_only, is_web_public,
             ARRAY[can_add_subscribers_group_id, can_administer_channel_group_id, can_subscribe_group_id]
         FROM zulip.zerver_stream
         WHERE realm_id = $1 AND $2 && ARRAY[can_add_subscribers_group_id,
             can_administer_channel_group_id, can_subscribe_group_id]
         ORDER BY id",
        &[&realm, &affected_groups],
    ).await?.into_iter().map(Channel::from_row).collect::<std::result::Result<Vec<_>, _>>()?;
    let recipients = tx
        .query(
            "SELECT id FROM zulip.zerver_userprofile WHERE realm_id = $1 AND is_active ORDER BY id",
            &[&realm],
        )
        .await?
        .iter()
        .map(|row| row.try_get(0))
        .collect::<std::result::Result<Vec<i32>, _>>()?;
    let mut events = Vec::new();
    for (ids, adding) in [(remove, false), (add, true)] {
        if ids.is_empty() {
            continue;
        }
        let mut previous = Vec::with_capacity(channels.len());
        for channel in &channels {
            previous.push(channel.viewers(tx, realm).await?);
        }
        let membership =
            change_direct_members(tx, realm, full_members, actor, &ids, adding).await?;
        events.push((recipients.clone(), membership));
        if affected_groups.contains(&workplace) {
            let counts = role_count_for_realm(tx, realm, &settings).await?;
            let extra = json!({"10": counts, "trigger": "user_membership_changed"}).to_string();
            tx.execute(
                "INSERT INTO zulip.zerver_realmauditlog
                 (realm_id, event_type, event_time, extra_data, backfilled, acting_user_id)
                 VALUES ($1, 725, clock_timestamp(), $2::text::jsonb, false, $3)",
                &[&realm, &extra, &actor],
            )
            .await?;
        }
        for (channel, before) in channels.iter().zip(previous) {
            let after = channel.viewers(tx, realm).await?;
            let (current, other) = if adding {
                (after, before)
            } else {
                (before, after)
            };
            let changed: Vec<_> = current
                .into_iter()
                .filter(|id| other.binary_search(id).is_err())
                .collect();
            if !changed.is_empty() {
                events.extend(channel_events(tx, realm, channel, changed, adding).await?);
            }
        }
    }
    Ok(events)
}

async fn channel_events(
    tx: &Transaction<'_>,
    realm: i32,
    channel: &Channel,
    recipients: Vec<i32>,
    adding: bool,
) -> Result<Events> {
    let id = channel.id;
    if !adding {
        return Ok(vec![(
            recipients,
            json!({
                "type":"stream", "op":"delete", "streams":[{"stream_id":id}],
                "stream_ids":[id], "for_archiving":false,
            }),
        )]);
    }
    let stream = load_channel_access_event(tx, realm, id, false)
        .await?
        .ok_or("Could not load channel metadata after changing full membership")?;
    let subscribers: Vec<i32> = tx
        .query(
            "SELECT user_profile_id FROM zulip.zerver_subscription
         WHERE recipient_id = $1 AND active AND is_user_active
         ORDER BY user_profile_id",
            &[&channel.recipient],
        )
        .await?
        .iter()
        .map(|row| row.try_get(0))
        .collect::<std::result::Result<_, _>>()?;
    Ok(vec![
        (
            recipients.clone(),
            json!({"type":"stream", "op":"create", "streams":[stream], "for_unarchiving":false}),
        ),
        (
            recipients,
            json!({"type":"subscription", "op":"peer_add", "stream_ids":[id], "user_ids":subscribers}),
        ),
    ])
}
