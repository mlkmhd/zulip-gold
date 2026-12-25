use serde_json::{Value, json};
use tokio_postgres::{Error, Row, Transaction};

use crate::draft_text::is_python_whitespace;
use crate::http::{
    ScheduledWriteConfig,
    activity::ActivityPublisher,
    api_key_write::CacheManifest,
    channel_details::load_channel_access_event,
    locale::Locales,
    message_send::{self, DirectMode, Input},
    scheduled_body::Body,
    user_create_profile::AccountRole,
    user_reactivate::role_count_for_realm,
    user_settings_write::UserCache,
};

use super::{
    Policy, RoleMessages, group_write::active_recipients, user_audiences::profile_audiences,
};

pub(super) struct Update {
    pub cache: UserCache,
    pub events: Vec<(Vec<i32>, Value)>,
}

pub(super) async fn change_role(
    tx: &Transaction<'_>,
    realm: i32,
    profile: &Row,
    next: AccountRole,
) -> Result<Option<Update>, Error> {
    let user: i32 = profile.try_get("id")?;
    let Some(current) = AccountRole::from_id(profile.try_get("role")?) else {
        return Ok(None);
    };
    let gains_public_access = current == AccountRole::Guest;
    let Some(groups) = tx.query_opt(
        "SELECT old_group.usergroup_ptr_id AS old_group, new_group.usergroup_ptr_id AS new_group,
                r.workplace_users_group_id, workplace.name AS workplace_role,
                directory.name = 'role:everyone' AS public_profiles
         FROM zulip.zerver_realm r
         JOIN zulip.zerver_namedusergroup directory
             ON directory.usergroup_ptr_id=r.can_access_all_users_group_id
             AND directory.realm_id=r.id AND directory.is_system_group
             AND directory.name IN ('role:everyone', 'role:members')
         JOIN zulip.zerver_namedusergroup old_group ON old_group.realm_id=r.id
             AND old_group.is_system_group AND old_group.name=$3
         JOIN zulip.zerver_namedusergroup new_group ON new_group.realm_id=r.id
             AND new_group.is_system_group AND new_group.name=$4
         LEFT JOIN zulip.zerver_namedusergroup workplace ON workplace.usergroup_ptr_id=r.workplace_users_group_id
             AND workplace.realm_id=r.id AND workplace.is_system_group
         WHERE r.id=$1
           AND EXISTS (SELECT 1 FROM zulip.zerver_usergroupmembership
               WHERE user_profile_id=$2 AND user_group_id=old_group.usergroup_ptr_id)
           AND NOT EXISTS (SELECT 1 FROM zulip.zerver_usergroupmembership
               WHERE user_profile_id=$2 AND user_group_id=new_group.usergroup_ptr_id)
           AND ($5 OR NOT EXISTS (
               SELECT 1 FROM zulip.zerver_stream s WHERE s.realm_id=r.id
                 AND s.invite_only AND NOT s.is_web_public AND NOT s.deactivated
                 AND NOT EXISTS (SELECT 1 FROM zulip.zerver_subscription sub
                     WHERE sub.user_profile_id=$2 AND sub.recipient_id=s.recipient_id AND sub.active)))",
        &[
            &realm,
            &user,
            &current.primary_group(),
            &next.primary_group(),
            &(current.is_admin() && next.is_admin()),
        ],
    ).await? else {
        return Ok(None);
    };
    let public_channel = if gains_public_access || next == AccountRole::Guest {
        let channels = tx
            .query(
                "SELECT s.id::bigint, EXISTS (
                 SELECT 1 FROM zulip.zerver_recipient r
                 WHERE r.id=s.recipient_id AND r.type=2 AND r.type_id=s.id
             ) AS has_recipient
             FROM zulip.zerver_stream s
             WHERE s.realm_id=$1 AND NOT s.invite_only AND NOT s.is_web_public AND NOT s.deactivated
               AND NOT EXISTS (SELECT 1 FROM zulip.zerver_subscription sub
                   WHERE sub.user_profile_id=$2 AND sub.recipient_id=s.recipient_id AND sub.active)
             LIMIT 2",
                &[&realm, &user],
            )
            .await?;
        // Django emits the channel IDs in the order of its unordered channel query.
        match channels.as_slice() {
            [] => None,
            [channel] if channel.try_get::<_, bool>("has_recipient")? => {
                Some(channel.try_get::<_, i64>(0)?)
            }
            _ => return Ok(None),
        }
    } else {
        None
    };
    let gained_channel = if let Some(channel) = public_channel.filter(|_| gains_public_access) {
        let Some(events) = gained_channel_events(tx, realm, channel).await? else {
            return Ok(None);
        };
        Some(events)
    } else {
        None
    };
    let recipients = active_recipients(tx, realm).await?;
    if recipients.is_empty() {
        return Ok(None);
    }
    let role_recipients = if groups.try_get("public_profiles")? {
        recipients.clone()
    } else {
        let Some((_, viewers)) = profile_audiences(tx, realm, user, false).await? else {
            return Ok(None);
        };
        viewers
    };
    let old_group: i64 = groups.try_get("old_group")?;
    let new_group: i64 = groups.try_get("new_group")?;
    let full_members = if current == AccountRole::Member || next == AccountRole::Member {
        let Some(row) = full_membership(tx, realm, user, next == AccountRole::Member).await? else {
            return Ok(None);
        };
        if row.try_get::<_, bool>("affects_streams")? {
            return Ok(None);
        }
        let was_member: bool = row.try_get("was_member")?;
        let will_be_member: bool = row.try_get("will_be_member")?;
        if was_member == will_be_member {
            None
        } else {
            Some((row.try_get::<_, i64>("id")?, will_be_member))
        }
    } else {
        None
    };
    tx.execute(
        "UPDATE zulip.zerver_userprofile SET role=$3 WHERE id=$1 AND realm_id=$2",
        &[&user, &realm, &next.id()],
    )
    .await?;
    tx.execute(
        "DELETE FROM zulip.zerver_usergroupmembership WHERE user_profile_id=$1 AND user_group_id=$2",
        &[&user, &old_group],
    ).await?;
    tx.execute(
        "INSERT INTO zulip.zerver_usergroupmembership (user_profile_id, user_group_id) VALUES ($1, $2)",
        &[&user, &new_group],
    ).await?;
    if let Some((group, add)) = full_members {
        let sql = if add {
            "INSERT INTO zulip.zerver_usergroupmembership (user_profile_id, user_group_id) VALUES ($1, $2)"
        } else {
            "DELETE FROM zulip.zerver_usergroupmembership WHERE user_profile_id=$1 AND user_group_id=$2"
        };
        tx.execute(sql, &[&user, &group]).await?;
    }
    let counts = role_count_for_realm(tx, realm, &groups).await?;
    let audit = json!({"1":current.id(),"2":next.id(),"10":counts}).to_string();
    tx.execute(
        "INSERT INTO zulip.zerver_realmauditlog
            (realm_id, modified_user_id, event_type, event_time, extra_data, backfilled)
         VALUES ($1, $2, 105, clock_timestamp(), $3::text::jsonb, false)",
        &[&realm, &user, &audit],
    )
    .await?;
    tx.execute(
        "WITH event AS MATERIALIZED (SELECT clock_timestamp() AS timestamp)
         INSERT INTO zulip.zerver_realmauditlog
             (realm_id, modified_user_id, modified_user_group_id, event_type, event_time, extra_data, backfilled)
         SELECT $1, $2, membership.group_id, membership.event_type, event.timestamp, '{}'::jsonb, false
         FROM (VALUES ($3::bigint, 704, 1), ($4::bigint, 703, 2)) membership(group_id, event_type, position)
         CROSS JOIN event ORDER BY position",
        &[&realm, &user, &old_group, &new_group],
    ).await?;
    let mut keys = UserCache::profile_keys(
        user,
        realm,
        profile.try_get("email")?,
        profile.try_get("delivery_email")?,
        profile.try_get("api_key")?,
    );
    keys.extend([
        format!("realm_user_dicts:{realm}"),
        format!("active_non_guest_user_ids:{realm}"),
        format!("active_guest_user_ids:{realm}"),
    ]);
    let cache = UserCache::from_keys(keys);
    let mut events = vec![
        (
            role_recipients,
            json!({"type":"realm_user","op":"update","person":{"user_id":user,"role":next.id()}}),
        ),
        (
            recipients.clone(),
            json!({"type":"user_group","op":"remove_members","group_id":old_group,"user_ids":[user]}),
        ),
        (
            recipients.clone(),
            json!({"type":"user_group","op":"add_members","group_id":new_group,"user_ids":[user]}),
        ),
    ];
    if let Some((group, add)) = full_members {
        let (event_type, op): (i16, &str) = if add {
            (703, "add_members")
        } else {
            (704, "remove_members")
        };
        tx.execute(
            "INSERT INTO zulip.zerver_realmauditlog
                (realm_id, modified_user_id, modified_user_group_id, event_type, event_time, extra_data, backfilled)
             VALUES ($1, $2, $3, $4, clock_timestamp(), '{}'::jsonb, false)",
            &[&realm, &user, &group, &event_type],
        ).await?;
        events.push((
            recipients,
            json!({"type":"user_group","op":op,"group_id":group,"user_ids":[user]}),
        ));
    }
    if let Some(channel_events) = gained_channel {
        events.extend(channel_events.map(|event| (vec![user], event)));
    } else if let Some(channel) = public_channel {
        events.push((
            vec![user],
            json!({"type":"stream","op":"delete","streams":[{"stream_id":channel}],
                   "stream_ids":[channel],"for_archiving":false}),
        ));
    }
    Ok(Some(Update { cache, events }))
}

async fn gained_channel_events(
    tx: &Transaction<'_>,
    realm: i32,
    channel: i64,
) -> Result<Option<[Value; 2]>, Error> {
    let Some(stream) = load_channel_access_event(tx, realm, channel).await? else {
        return Ok(None);
    };
    let mut subscribers = Vec::new();
    for row in tx
        .query(
            "SELECT DISTINCT sub.user_profile_id, u.realm_id
             FROM zulip.zerver_subscription sub
             JOIN zulip.zerver_recipient r ON r.id=sub.recipient_id
             JOIN zulip.zerver_userprofile u ON u.id=sub.user_profile_id
             WHERE r.type=2 AND r.type_id=$1::bigint AND sub.active AND sub.is_user_active
             ORDER BY sub.user_profile_id",
            &[&channel],
        )
        .await?
    {
        if row.try_get::<_, i32>("realm_id")? != realm {
            return Ok(None);
        }
        subscribers.push(row.try_get::<_, i32>("user_profile_id")?);
    }
    Ok(Some([
        json!({"type":"stream","op":"create","streams":[stream],"for_unarchiving":false}),
        json!({"type":"subscription","op":"peer_add","stream_ids":[channel],"user_ids":subscribers}),
    ]))
}

async fn full_membership(
    tx: &Transaction<'_>,
    realm: i32,
    user: i32,
    becomes_member: bool,
) -> Result<Option<Row>, Error> {
    tx.query_opt(
        "WITH RECURSIVE full_members AS (
             SELECT usergroup_ptr_id AS id
             FROM zulip.zerver_namedusergroup
             WHERE realm_id=$1 AND is_system_group AND name='role:fullmembers'
         ), ancestors(id) AS (
             SELECT id FROM full_members
             UNION
             SELECT m.supergroup_id FROM zulip.zerver_groupgroupmembership m
             JOIN ancestors ON ancestors.id=m.subgroup_id
         ), membership AS (
             SELECT f.id,
                    EXISTS (SELECT 1 FROM zulip.zerver_usergroupmembership
                            WHERE user_profile_id=$2 AND user_group_id=f.id) AS was_member,
                    ($3 AND statement_timestamp() - u.date_joined >=
                        make_interval(days => r.waiting_period_threshold)) AS will_be_member
             FROM full_members f
             JOIN zulip.zerver_userprofile u ON u.id=$2 AND u.realm_id=$1
             JOIN zulip.zerver_realm r ON r.id=u.realm_id
         )
         SELECT *, was_member <> will_be_member AND EXISTS (
             SELECT 1 FROM zulip.zerver_stream s
             JOIN ancestors a ON a.id IN (
                 s.can_add_subscribers_group_id, s.can_administer_channel_group_id, s.can_subscribe_group_id
             )
             WHERE s.realm_id=$1
         ) AS affects_streams
         FROM membership",
        &[&realm, &user, &becomes_member],
    ).await
}

pub(super) struct RoleNotice {
    input: Input,
    body: Body,
    sender: i32,
    client: i32,
    target: i32,
}

impl RoleNotice {
    pub(super) async fn prepare(
        tx: &Transaction<'_>,
        policy: &Policy,
        messages: &RoleMessages,
        profile: &Row,
        next: AccountRole,
        language: &str,
    ) -> Result<Option<Self>, Error> {
        let Some(current) = AccountRole::from_id(profile.try_get("role")?) else {
            return Ok(None);
        };
        let (Some(old_role), Some(new_role)) = (notice_role(current), notice_role(next)) else {
            return Ok(None);
        };
        let profile_language = profile.try_get("default_language")?;
        let Some(content) = localized_notice(
            &messages.locales,
            language,
            profile_language,
            old_role,
            new_role,
        ) else {
            return Ok(None);
        };
        let messages = &messages.settings;
        if messages.realm_urls.get(&policy.realm_id) != Some(&policy.origin)
            || content.chars().count() > messages.max_message_length
        {
            return Ok(None);
        }
        let Some(email) = policy.role_notification_bot.as_deref() else {
            return Ok(None);
        };
        if !messages
            .cross_realm_bot_emails
            .as_ref()
            .is_some_and(|bots| crate::draft_recipients::is_cross_realm_bot(email, bots))
        {
            return Ok(None);
        }
        let Some(bot) = tx
            .query_opt(
                "SELECT bot.id, c.id FROM zulip.zerver_userprofile bot
                 JOIN zulip.zerver_client c ON c.name='Internal'
                 WHERE upper(bot.email::text)=upper($1::text) AND bot.is_bot AND bot.is_active",
                &[&email],
            )
            .await?
        else {
            return Ok(None);
        };
        let sender = bot.try_get(0)?;
        let target = profile.try_get("id")?;
        let Some((body, None)) = message_send::prepare_send_body(
            tx,
            messages,
            policy.realm_id,
            sender,
            &content,
            &policy.origin,
            false,
        )
        .await?
        else {
            return Ok(None);
        };
        Ok(Some(Self {
            input: Input::internal_direct(content, target),
            body,
            sender,
            client: bot.try_get(1)?,
            target,
        }))
    }

    pub(super) async fn send(
        self,
        tx: Transaction<'_>,
        realm: i32,
        messages: &ScheduledWriteConfig,
        activity: &ActivityPublisher,
        update: Update,
        profile_cache: &CacheManifest,
    ) -> Result<bool, Box<dyn std::error::Error + Send + Sync>> {
        let cache = messages
            .send_cache
            .as_ref()
            .expect("validated role notice cache");
        let Some(direct) = self
            .input
            .prepare_direct(
                tx,
                messages,
                self.sender,
                realm,
                &[self.target],
                DirectMode::BotMessage(self.body),
            )
            .await?
        else {
            return Ok(false);
        };
        let mut notifications = Vec::new();
        for (audience, event) in update.events {
            let queues = activity
                .notification_queues(realm, &audience)
                .await
                .ok_or("no SCIM role event queues")?;
            notifications.push((queues, event));
        }
        let mut notifications = notifications.into_iter();
        let (role_queues, role_event) = notifications.next().ok_or("missing SCIM role event")?;
        let (tx, mut notice) = direct.stage_notice(&self.input, self.client, cache).await?;
        let notice_queues = activity
            .notification_queues(realm, &notice.recipients)
            .await
            .ok_or("no SCIM role notice queues")?;
        profile_cache.invalidate(&update.cache).await?;
        notice.warm(cache).await;
        tx.commit().await?;
        profile_cache.invalidate(&update.cache).await?;
        activity.notify_queues(role_queues, role_event).await?;
        notice.publish(activity, notice_queues).await?;
        for (queues, event) in notifications {
            activity.notify_queues(queues, event).await?;
        }
        Ok(true)
    }
}

fn notice_role(role: AccountRole) -> Option<&'static str> {
    Some(match role {
        AccountRole::Owner => "Organization owner",
        AccountRole::Administrator => "Organization administrator",
        AccountRole::Moderator => "Moderator",
        AccountRole::Member => "Member",
        AccountRole::Guest => return None,
    })
}

fn localized_notice(
    locales: &Locales,
    request_language: &str,
    profile_language: &str,
    old_role: &str,
    new_role: &str,
) -> Option<String> {
    const INTRO: &str = "The following changes have been made to your account.";
    const CHANGES: &str =
        "\n- **Old {field_name}:** {old_value}\n- **New {field_name}:** {new_value}\n";
    let old_role = locales.translated(request_language, old_role)?;
    let new_role = locales.translated(request_language, new_role)?;
    let intro = locales.translated(profile_language, INTRO)?;
    let changes = locales
        .translated(profile_language, CHANGES)?
        .replace("{field_name}", "role")
        .replace("{old_value}", old_role)
        .replace("{new_value}", new_role);
    if changes.contains(['{', '}']) {
        return None;
    }
    let content = format!("{intro}{changes}");
    Some(content.trim_matches(is_python_whitespace).to_owned())
}
