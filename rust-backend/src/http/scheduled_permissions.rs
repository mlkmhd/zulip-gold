use std::collections::HashSet;

use tokio_postgres::{Error, Row, Transaction};

use super::database::postgres_sql;
use crate::{
    draft_recipients::is_cross_realm_bot,
    role_permissions::has_system_group_permission,
    send_permissions::{
        CHANNEL_HAS_ACTIVE_SUBSCRIBERS_SQL, CONVERSATION_EXISTS_SQL, HAS_ACTIVE_MEMBER_SQL,
        INACCESSIBLE_RECIPIENTS_SQL, RECURSIVE_GROUP_IDS_SQL,
    },
};

#[derive(PartialEq, Eq)]
pub(super) enum ChannelError {
    Missing(i64),
    Posting,
    ChannelWildcard,
    TopicWildcard,
    TopicCreation,
    Inaccessible(String),
    InvalidTopic(usize),
    TopicPolicy {
        empty: bool,
        sender_language: String,
    },
}

#[derive(PartialEq, Eq)]
pub(super) enum Decision<T = (), E = &'static str> {
    Checked(T),
    Denied(E),
    Delegate,
}

// System groups are evaluated by role, even when membership rows exist.
// For other groups Django tests active membership including named subgroups.
async fn permitted(
    tx: &Transaction<'_>,
    group: i64,
    system_name: Option<&str>,
    people: &[Row],
    ids: &[i32],
) -> Result<bool, Error> {
    if let Some(name) = system_name {
        for person in people {
            if has_system_group_permission(
                person.try_get("role")?,
                person.try_get("provisional")?,
                name,
            ) {
                return Ok(true);
            }
        }
        Ok(false)
    } else {
        tx.query_one(&postgres_sql(HAS_ACTIVE_MEMBER_SQL), &[&group, &ids])
            .await?
            .try_get(0)
    }
}

pub(super) enum DirectPolicy {
    Allowed,
    Denied(&'static str),
    RequiresHistory,
}

impl DirectPolicy {
    pub async fn rejection(
        self,
        tx: &Transaction<'_>,
        realm: i32,
        recipient: i32,
    ) -> Result<Option<&'static str>, Error> {
        match self {
            Self::Allowed => Ok(None),
            Self::Denied(reason) => Ok(Some(reason)),
            Self::RequiresHistory => {
                // A draft or schedule alone does not establish a conversation.
                let exists: bool = tx
                    .query_one(
                        &postgres_sql(CONVERSATION_EXISTS_SQL),
                        &[&realm, &recipient],
                    )
                    .await?
                    .try_get(0)?;
                Ok((!exists).then_some(
                    "You do not have permission to initiate direct message conversations.",
                ))
            }
        }
    }
}

// Mention lookup and DM addressing use the same visibility rules.
// Check all candidates together before exposing names or identifiers.
pub(super) async fn inaccessible_users(
    tx: &Transaction<'_>,
    sender: i32,
    visibility: i64,
    users: &[i32],
) -> Result<HashSet<i32>, Error> {
    let unrestricted: bool = tx
        .query_one(
            &postgres_sql(HAS_ACTIVE_MEMBER_SQL),
            &[&visibility, &&[sender][..]],
        )
        .await?
        .try_get(0)?;
    if unrestricted {
        return Ok(HashSet::new());
    }
    tx.query(
        &postgres_sql(INACCESSIBLE_RECIPIENTS_SQL),
        &[&users, &sender, &3i16, &2i16],
    )
    .await?
    .iter()
    .map(|row| row.try_get(0))
    .collect()
}

pub(super) enum DirectError {
    Inaccessible,
    CrossRealm,
    Deactivated(String),
}

pub(super) async fn check(
    tx: &Transaction<'_>,
    sender: i32,
    realm: i32,
    members: &[i32],
    requested: Option<&[i32]>,
    bots: Option<&HashSet<String>>,
    internal_sender: bool,
) -> Result<Decision<DirectPolicy, DirectError>, Error> {
    let people = tx.query(
        "SELECT u.id, u.role, u.is_bot, u.realm_id, u.email,
                CASE WHEN u.realm_id <> r.id THEN u.delivery_email END AS foreign_email,
                (NOT u.is_active AND NOT u.is_mirror_dummy) OR home.deactivated AS inactive,
                statement_timestamp() - u.date_joined < home.waiting_period_threshold * interval '24 hours' AS provisional,
                r.can_access_all_users_group_id AS visibility_id,
                r.direct_message_permission_group_id AS permission_id,
                r.direct_message_initiator_group_id AS initiator_id,
                permission.name AS permission, initiator.name AS initiator
         FROM zulip.zerver_realm r
         JOIN zulip.zerver_userprofile u ON u.id = ANY($2)
         JOIN zulip.zerver_realm home ON home.id = u.realm_id
         LEFT JOIN zulip.zerver_namedusergroup permission
           ON permission.usergroup_ptr_id = r.direct_message_permission_group_id
          AND permission.is_system_group AND permission.realm_id = r.id
         LEFT JOIN zulip.zerver_namedusergroup initiator
           ON initiator.usergroup_ptr_id = r.direct_message_initiator_group_id
          AND initiator.is_system_group AND initiator.realm_id = r.id
         WHERE r.id = $1 AND NOT r.deactivated
           AND (u.id <> $3 OR (u.is_active AND (u.realm_id = r.id OR ($4 AND u.is_bot))))
         ORDER BY u.id",
        &[&realm, &members, &sender, &internal_sender],
    ).await?;
    if people.len() != members.len() {
        return Ok(Decision::Delegate);
    }
    // Callers supply sorted, unique IDs including the sender.
    let sender_row = &people[members.binary_search(&sender).expect("sender in DM")];
    if members.len() == 1 {
        return Ok(Decision::Checked(DirectPolicy::Allowed));
    }
    // Addressee resolves IDs by delivery address. On failure the caller
    // selects the first invalid ID, including any missing recipients.
    let mut foreign = false;
    for row in &people {
        if let Some(email) = row.try_get::<_, Option<&str>>("foreign_email")? {
            if !bots.is_some_and(|trusted| is_cross_realm_bot(email, trusted)) {
                return Ok(Decision::Delegate);
            }
            foreign = true;
        }
    }
    // Guest visibility is checked before looking up or creating a DM group.
    // Otherwise an attempted send could itself create shared subscriptions.
    if sender_row.try_get::<_, i16>("role")? == 600 {
        let visibility: i64 = sender_row.try_get("visibility_id")?;
        // Django checks the requested recipients. The sender added
        // for the group hash need not have an existing subscription.
        let explicit_sender = requested.is_some_and(|ids| ids.contains(&sender));
        let recipients: Vec<_> = members
            .iter()
            .copied()
            .filter(|&id| explicit_sender || id != sender)
            .collect();
        if !inaccessible_users(tx, sender, visibility, &recipients)
            .await?
            .is_empty()
        {
            return Ok(Decision::Denied(DirectError::Inaccessible));
        }
    }
    // Validate activity only after guest visibility. The error includes
    // the recipient's public email and must never expose an invisible user.
    let mut inactive = std::collections::BTreeMap::new();
    for row in &people {
        if row.try_get::<_, bool>("inactive")? {
            inactive.insert(row.try_get::<_, i32>("id")?, row.try_get("email")?);
        }
    }
    if !inactive.is_empty() {
        return Ok(
            match super::scheduled_recipients::first_inactive(requested, inactive) {
                Some(email) => Decision::Denied(DirectError::Deactivated(email)),
                None => Decision::Delegate,
            },
        );
    }
    // validate_recipient_user_profiles uses the public address for
    // this second check, which includes the sender.
    if foreign && let Some(trusted) = bots {
        let mut realms = HashSet::new();
        for row in &people {
            if !is_cross_realm_bot(row.try_get("email")?, trusted) {
                realms.insert(row.try_get::<_, i32>("realm_id")?);
            }
        }
        if realms.len() > 1 {
            return Ok(Decision::Denied(DirectError::CrossRealm));
        }
    }
    // Bot senders and conversations with no other human are exempt
    // from both DM policies, after the recipient visibility check.
    let mut other_human = false;
    for person in &people {
        if person.try_get::<_, i32>("id")? != sender && !person.try_get::<_, bool>("is_bot")? {
            other_human = true;
            break;
        }
    }
    if sender_row.try_get::<_, bool>("is_bot")? || !other_human {
        return Ok(Decision::Checked(DirectPolicy::Allowed));
    }
    let permission = sender_row.try_get("permission")?;
    let authorized = permitted(
        tx,
        sender_row.try_get("permission_id")?,
        permission,
        &people,
        members,
    )
    .await?;
    if authorized
        && permitted(
            tx,
            sender_row.try_get("initiator_id")?,
            sender_row.try_get("initiator")?,
            std::slice::from_ref(sender_row),
            &[sender],
        )
        .await?
    {
        return Ok(Decision::Checked(DirectPolicy::Allowed));
    }

    Ok(Decision::Checked(if authorized {
        DirectPolicy::RequiresHistory
    } else if permission == Some("role:nobody") {
        DirectPolicy::Denied("Direct messages are disabled in this organization.")
    } else {
        DirectPolicy::Denied("This conversation does not include any users who can authorize it.")
    }))
}

pub(super) async fn channel_groups(tx: &Transaction<'_>, user: i32) -> Result<Vec<i64>, Error> {
    tx.query(&postgres_sql(RECURSIVE_GROUP_IDS_SQL), &[&user])
        .await?
        .iter()
        .map(|g| g.try_get(0))
        .collect()
}

// Apply Django's checks in order. A posting restriction takes precedence
// over access to the channel, followed by topic creation and topic policy.
pub(super) async fn channel(
    tx: &Transaction<'_>,
    sender: i32,
    realm: i32,
    stream: i64,
    topic: &str,
    webhook_reply: bool,
    alert: &mut Option<super::scheduled_bot_alert::Target>,
) -> Result<Decision<i32, ChannelError>, Error> {
    use crate::{
        message_topic::channel_topic_policy_violation, send_permissions::CHANNEL_TOPIC_EXISTS_SQL,
    };

    let Some(row) = tx.query_opt(
        "SELECT s.id, s.recipient_id, s.name, s.deactivated, u.default_language,
                CASE WHEN u.is_bot THEN u.bot_owner_id END AS owner_id,
                (u.last_reminder IS NOT NULL AND
                 u.last_reminder >= statement_timestamp() - interval '1 minute') AS recent_alert,
                s.topics_policy, r.topics_policy AS realm_policy,
                s.can_send_message_group_id, s.can_create_topic_group_id,
                s.can_subscribe_group_id, s.can_add_subscribers_group_id,
                (s.history_public_to_subscribers AND u.role <> 600) AS history_access,
                ((NOT s.invite_only AND u.role <> 600) OR s.is_web_public OR u.can_forge_sender OR EXISTS (
                     SELECT 1 FROM zulip.zerver_subscription sub
                     WHERE sub.recipient_id = s.recipient_id AND sub.active
                       AND (sub.user_profile_id = u.id OR (u.is_bot AND sub.user_profile_id = u.bot_owner_id))
                )) AS accessible,
                (SELECT usergroup_ptr_id FROM zulip.zerver_namedusergroup
                 WHERE realm_id = r.id AND is_system_group AND name = 'role:everyone') AS everyone
         FROM zulip.zerver_realm r
         JOIN zulip.zerver_userprofile u ON u.realm_id = r.id
         LEFT JOIN zulip.zerver_stream s ON s.realm_id = r.id AND s.id = $1
         WHERE r.id = $2 AND u.id = $3 AND NOT r.deactivated
           AND u.is_active AND (NOT u.is_bot OR ((u.bot_type = 1 OR ($4::boolean AND u.bot_type IN (3,4))) AND EXISTS (
               SELECT 1 FROM zulip.zerver_userprofile owner
               WHERE owner.id = u.bot_owner_id AND owner.realm_id = r.id AND owner.is_active
           )))",
        &[&stream, &realm, &sender, &webhook_reply],
    ).await? else {
        return Ok(Decision::Delegate);
    };
    let owner: Option<i32> = row.try_get("owner_id")?;
    // UserProfile.BOT_OWNER_STREAM_ALERT_WAITPERIOD suppresses a second
    // owner DM for one minute. Outside that window a missing or empty
    // channel needs the notification path even when sending will fail.
    if let Some(owner) = owner
        && !webhook_reply
        && !row.try_get::<_, bool>("recent_alert")?
    {
        if row.try_get::<_, Option<i64>>("id")?.is_none() {
            *alert = Some(super::scheduled_bot_alert::Target {
                owner,
                channel: None,
            });
            return Ok(Decision::Denied(ChannelError::Missing(stream)));
        }
        let Some(id) = row
            .try_get::<_, Option<i64>>("id")?
            .and_then(|id| i32::try_from(id).ok())
        else {
            return Ok(Decision::Delegate);
        };
        let occupied: bool = tx
            .query_one(
                &postgres_sql(CHANNEL_HAS_ACTIVE_SUBSCRIBERS_SQL),
                &[&id, &2i16],
            )
            .await?
            .try_get(0)?;
        if !occupied {
            *alert = Some(super::scheduled_bot_alert::Target {
                owner,
                channel: Some(row.try_get("name")?),
            });
        }
    } else if row.try_get::<_, Option<i64>>("id")?.is_none() {
        return Ok(Decision::Denied(ChannelError::Missing(stream)));
    }
    let Some(recipient) = row.try_get::<_, Option<i32>>("recipient_id")? else {
        return Ok(Decision::Delegate);
    };
    let policy = || -> Result<Decision<i32, ChannelError>, Error> {
        if channel_topic_policy_violation(
            row.try_get("topics_policy")?,
            row.try_get("realm_policy")?,
            topic.is_empty(),
        )
        .is_some()
        {
            return Ok(Decision::Denied(ChannelError::TopicPolicy {
                empty: topic.is_empty(),
                sender_language: row.try_get("default_language")?,
            }));
        }
        Ok(Decision::Checked(recipient))
    };
    let everyone: i64 = row.try_get("everyone")?;
    let send: i64 = row.try_get("can_send_message_group_id")?;
    let create: i64 = row.try_get("can_create_topic_group_id")?;
    let accessible: bool = row.try_get("accessible")?;
    let archived: bool = row.try_get("deactivated")?;
    if !archived && accessible && send == everyone && create == everyone {
        return policy();
    }
    let groups = channel_groups(tx, sender).await?;
    let owner_groups = match owner {
        Some(owner) => channel_groups(tx, owner).await?,
        None => Vec::new(),
    };
    // Owner groups can grant posting or topic creation. Only the
    // sender's own groups count for access through channel history.
    let permitted =
        |group| group == everyone || groups.contains(&group) || owner_groups.contains(&group);
    if !permitted(send) {
        return Ok(Decision::Denied(ChannelError::Posting));
    }
    if archived
        || (!accessible
            && (!row.try_get::<_, bool>("history_access")?
                || !(groups.contains(&row.try_get("can_subscribe_group_id")?)
                    || groups.contains(&row.try_get("can_add_subscribers_group_id")?))))
    {
        return Ok(Decision::Denied(ChannelError::Inaccessible(
            row.try_get("name")?,
        )));
    }
    if !permitted(create) {
        let exists: bool = tx
            .query_one(
                &postgres_sql(CHANNEL_TOPIC_EXISTS_SQL),
                &[&realm, &recipient, &topic],
            )
            .await?
            .try_get(0)?;
        if !exists {
            return Ok(Decision::Denied(ChannelError::TopicCreation));
        }
    }
    policy()
}

// Realm.WILDCARD_MENTION_THRESHOLD applies separately to the channel
// and topic audiences. Check channel mentions first, as in check_message.
const TOPIC_PARTICIPANTS: &str = "WITH messages AS (
    SELECT id, sender_id FROM zulip.zerver_message
    WHERE realm_id = $1 AND recipient_id = $2 AND is_channel_message
      AND upper(subject::text) = upper($3)
), participants AS (
    SELECT sender_id AS user_id FROM messages
    UNION SELECT r.user_profile_id FROM zulip.zerver_reaction r
          JOIN messages m ON m.id = r.message_id
    UNION SELECT $4::integer
)";

pub(super) async fn topic_participants(
    tx: &Transaction<'_>,
    realm: i32,
    recipient: i32,
    topic: &str,
    sender: i32,
) -> Result<Vec<i32>, Error> {
    tx.query(
        &format!("{TOPIC_PARTICIPANTS} SELECT user_id FROM participants ORDER BY user_id"),
        &[&realm, &recipient, &topic, &sender],
    )
    .await?
    .iter()
    .map(|row| row.try_get(0))
    .collect()
}

pub(super) async fn check_wildcards(
    tx: &Transaction<'_>,
    sender: i32,
    realm: i32,
    recipient: i32,
    topic: &str,
    mentions: super::scheduled_mentions::Wildcards,
) -> Result<Option<ChannelError>, Error> {
    if !mentions.channel && !mentions.topic {
        return Ok(None);
    }
    const THRESHOLD: i64 = 15;
    let channel_large = mentions.channel
        && tx
            .query_one(
                "SELECT EXISTS (SELECT 1 FROM zulip.zerver_subscription
         WHERE recipient_id = $1 AND active AND is_user_active OFFSET $2)",
                &[&recipient, &THRESHOLD],
            )
            .await?
            .try_get::<_, bool>(0)?;
    let error = if channel_large {
        ChannelError::ChannelWildcard
    } else if mentions.topic
        && tx
            .query_one(
                &format!(
                    "{TOPIC_PARTICIPANTS} SELECT EXISTS (SELECT 1 FROM participants OFFSET $5)"
                ),
                &[&realm, &recipient, &topic, &sender, &THRESHOLD],
            )
            .await?
            .try_get::<_, bool>(0)?
    {
        ChannelError::TopicWildcard
    } else {
        return Ok(None);
    };
    // This policy is based on the sender's own group memberships. It
    // does not inherit posting permissions from a bot owner.
    let group: i64 = tx
        .query_one(
            "SELECT can_mention_many_users_group_id FROM zulip.zerver_realm WHERE id = $1",
            &[&realm],
        )
        .await?
        .try_get(0)?;
    let allowed: bool = tx
        .query_one(
            &postgres_sql(HAS_ACTIVE_MEMBER_SQL),
            &[&group, &&[sender][..]],
        )
        .await?
        .try_get(0)?;
    Ok((!allowed).then_some(error))
}
