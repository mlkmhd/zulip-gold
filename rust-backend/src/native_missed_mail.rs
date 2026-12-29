//! Native scheduling and delivery for standard offline message notifications.

#[cfg(feature = "http")]
use std::collections::{BTreeMap, HashSet};

#[cfg(feature = "http")]
fn users(value: &serde_json::Value) -> impl Iterator<Item = i32> + '_ {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|user| i32::try_from(user.as_i64().or_else(|| user["id"].as_i64())?).ok())
}

#[cfg(feature = "http")]
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct RecipientNotification {
    trigger: &'static str,
    group: Option<i64>,
}

#[cfg(feature = "http")]
impl RecipientNotification {
    fn new(trigger: &'static str) -> Self {
        Self {
            trigger,
            group: None,
        }
    }
}

#[cfg(feature = "http")]
pub(crate) fn due_recipients(
    notice: &serde_json::Value,
) -> Option<(i32, BTreeMap<i32, RecipientNotification>)> {
    let event = notice.get("event")?;
    if event["type"].as_str()? != "message" || event["disable_external_notifications"].as_bool()? {
        return None;
    }
    let message = i32::try_from(event["message"].as_i64()?).ok()?;
    let sender = i32::try_from(event["message_dict"]["sender_id"].as_i64()?).ok()?;
    let recipients: HashSet<_> = users(&notice["users"]).collect();
    let muted: HashSet<_> = users(&event["muted_sender_user_ids"]).collect();
    let bots: HashSet<_> = users(&event["all_bot_user_ids"]).collect();
    let idle = users(&event["presence_idle_user_ids"]).filter(|id| {
        *id != sender && recipients.contains(id) && !muted.contains(id) && !bots.contains(id)
    });
    let due = match event["message_dict"]["type"].as_str()? {
        "private" => {
            let disabled: HashSet<_> =
                users(&event["dm_mention_email_disabled_user_ids"]).collect();
            idle.filter(|id| !disabled.contains(id))
                .map(|id| (id, RecipientNotification::new("direct_message")))
                .collect()
        }
        "stream" => {
            let followed: HashSet<_> = users(&event["followed_topic_email_user_ids"]).collect();
            let channel: HashSet<_> = users(&event["stream_email_user_ids"]).collect();
            let disabled: HashSet<_> =
                users(&event["dm_mention_email_disabled_user_ids"]).collect();
            let notification_flags: BTreeMap<_, _> = notice["users"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|recipient| {
                    let id = i32::try_from(recipient["id"].as_i64()?).ok()?;
                    let group = recipient["mentioned_user_group_id"].as_i64();
                    Some((id, (recipient["flags"].as_array()?, group)))
                })
                .collect();
            let wildcard_triggers = [
                (
                    "topic_wildcard_mentioned",
                    "topic_wildcard_mention_in_followed_topic_user_ids",
                    "topic_wildcard_mentioned_in_followed_topic",
                ),
                (
                    "stream_wildcard_mentioned",
                    "stream_wildcard_mention_in_followed_topic_user_ids",
                    "stream_wildcard_mentioned_in_followed_topic",
                ),
                (
                    "topic_wildcard_mentioned",
                    "topic_wildcard_mention_user_ids",
                    "topic_wildcard_mentioned",
                ),
                (
                    "stream_wildcard_mentioned",
                    "stream_wildcard_mention_user_ids",
                    "stream_wildcard_mentioned",
                ),
            ]
            .map(|(flag, key, trigger)| {
                (flag, users(&event[key]).collect::<HashSet<_>>(), trigger)
            });
            idle.filter_map(|id| {
                let has_flag = |label| {
                    notification_flags
                        .get(&id)
                        .is_some_and(|(flags, _)| flags.iter().any(|flag| flag == label))
                };
                let mention = if disabled.contains(&id) {
                    None
                } else if has_flag("mentioned") {
                    Some("mentioned")
                } else {
                    wildcard_triggers
                        .iter()
                        .find_map(|(flag, recipients, trigger)| {
                            (recipients.contains(&id) && has_flag(*flag)).then_some(*trigger)
                        })
                };
                if let Some(trigger) = mention {
                    let group = if trigger == "mentioned" {
                        notification_flags.get(&id).and_then(|(_, group)| *group)
                    } else {
                        None
                    };
                    Some((id, RecipientNotification { trigger, group }))
                } else if followed.contains(&id) {
                    Some((
                        id,
                        RecipientNotification::new("followed_topic_email_notify"),
                    ))
                } else if channel.contains(&id) {
                    Some((id, RecipientNotification::new("stream_email_notify")))
                } else {
                    None
                }
            })
            .collect()
        }
        _ => return None,
    };
    Some((message, due))
}

#[cfg(feature = "http")]
pub(crate) async fn schedule(
    database: &mut tokio_postgres::Client,
    message: i32,
    due: BTreeMap<i32, RecipientNotification>,
) -> Result<(), tokio_postgres::Error> {
    let mut users = Vec::with_capacity(due.len());
    let mut triggers = Vec::with_capacity(due.len());
    let mut groups = Vec::with_capacity(due.len());
    for (user, notification) in due {
        users.push(user);
        triggers.push(notification.trigger);
        groups.push(notification.group);
    }
    let tx = database.transaction().await?;
    // Share the per-user batching order with the legacy ingress worker.
    tx.query(
        "SELECT id FROM zulip.zerver_userprofile WHERE id=ANY($1) ORDER BY id FOR NO KEY UPDATE",
        &[&users],
    )
    .await?;
    tx.execute(
        "INSERT INTO zulip.zerver_scheduledmessagenotificationemail
             (user_profile_id,message_id,trigger,mentioned_user_group_id,scheduled_timestamp)
         SELECT u.id,m.id,w.trigger,w.group_id,COALESCE((SELECT scheduled_timestamp
             FROM zulip.zerver_scheduledmessagenotificationemail existing
             WHERE existing.user_profile_id=u.id ORDER BY existing.id LIMIT 1),
             statement_timestamp()+u.email_notifications_batching_period_seconds*interval '1 second')
         FROM unnest($1::integer[],$2::text[],$3::bigint[]) AS w(user_id,trigger,group_id)
         JOIN zulip.zerver_userprofile u ON u.id=w.user_id
         JOIN zulip.zerver_message m ON m.id=$4 AND m.realm_id=u.realm_id
         JOIN zulip.zerver_realm r ON r.id=m.realm_id
         JOIN zulip.zerver_recipient recipient ON recipient.id=m.recipient_id
         JOIN zulip.zerver_usermessage um ON um.message_id=m.id AND um.user_profile_id=u.id
         WHERE u.is_active AND NOT u.is_bot AND NOT r.deactivated AND (um.flags&1)=0
           AND (w.group_id IS NULL OR EXISTS (
               SELECT FROM zulip.zerver_namedusergroup named
               WHERE named.usergroup_ptr_id=w.group_id AND named.realm_id=r.id AND NOT named.deactivated
           ))
           AND ((w.trigger='direct_message' AND recipient.type IN (1,3) AND u.enable_offline_email_notifications)
                OR (recipient.type=2 AND w.trigger<>'direct_message'
                    AND (w.trigger IN ('stream_email_notify','followed_topic_email_notify')
                         OR u.enable_offline_email_notifications)))
           AND NOT EXISTS (SELECT 1 FROM zulip.zerver_muteduser muted
                           WHERE muted.user_profile_id=u.id AND muted.muted_user_id=m.sender_id)
           AND NOT EXISTS (SELECT 1 FROM zulip.zerver_scheduledmessagenotificationemail existing
                           WHERE existing.user_profile_id=u.id AND existing.message_id=m.id
                             AND existing.trigger=w.trigger
                             AND existing.mentioned_user_group_id IS NOT DISTINCT FROM w.group_id)",
        &[&users,&triggers,&groups,&message],
    ).await?;
    tx.commit().await?;
    Ok(())
}

#[cfg(feature = "native-email-worker")]
mod delivery {
    use std::{error::Error, fmt::Write, time::Duration};

    use tokio_postgres::{Client, Transaction};

    use crate::{
        native_mail_job::TextEmail,
        native_mail_worker::MissedMail,
        postgres_connection,
        url_fragments::{encode_channel, encode_hash_component, encode_user_ids},
    };

    const TRIGGERS: &[&str] = &[
        "direct_message",
        "mentioned",
        "topic_wildcard_mentioned_in_followed_topic",
        "stream_wildcard_mentioned_in_followed_topic",
        "topic_wildcard_mentioned",
        "stream_wildcard_mentioned",
        "stream_email_notify",
        "followed_topic_email_notify",
    ];

    pub(crate) async fn watch(
        dsn: &str,
        settings: MissedMail<'_>,
        deliver: impl AsyncFn(TextEmail, Option<String>) -> Result<(), Box<dyn Error>>,
    ) -> Result<(), Box<dyn Error>> {
        let configuration = postgres_connection::local_config(dsn, "native missed email")?;
        let interval = Duration::from_secs(10);
        loop {
            if let Err(error) = watch_connection(&configuration, settings, &deliver).await {
                eprintln!("Native missed-message email delivery will retry: {error}");
            }
            tokio::time::sleep(interval).await;
        }
    }

    async fn watch_connection(
        configuration: &tokio_postgres::Config,
        settings: MissedMail<'_>,
        deliver: &impl AsyncFn(TextEmail, Option<String>) -> Result<(), Box<dyn Error>>,
    ) -> Result<(), Box<dyn Error>> {
        let mut connection = postgres_connection::open(configuration, false).await?;
        loop {
            let mut after = 0;
            while let Some(user) = deliver_user(&mut connection, after, settings, deliver).await? {
                after = user;
            }
            tokio::time::sleep(Duration::from_secs(10)).await;
        }
    }

    async fn deliver_user(
        database: &mut Client,
        after: i32,
        settings: MissedMail<'_>,
        deliver: &impl AsyncFn(TextEmail, Option<String>) -> Result<(), Box<dyn Error>>,
    ) -> Result<Option<i32>, Box<dyn Error>> {
        let tx = database.transaction().await?;
        let Some(next) = tx.query_opt(
            "SELECT user_profile_id FROM zulip.zerver_scheduledmessagenotificationemail
             WHERE user_profile_id>$1 AND trigger=ANY($2) AND scheduled_timestamp<=statement_timestamp()
             ORDER BY user_profile_id,id LIMIT 1 FOR UPDATE SKIP LOCKED",
            &[&after,&TRIGGERS],
        ).await? else { return Ok(None) };
        let user: i32 = next.try_get(0)?;
        let rows = tx.query(
            "SELECT n.id,n.message_id,u.delivery_email::text,r.id AS realm,r.name AS realm_name,
                    u.default_language, m.content,m.subject,recipient.type,named.name AS mentioned_group,
                    m.recipient_id,stream.id AS channel,stream.name AS channel_name,
                    ARRAY(SELECT s.user_profile_id::bigint FROM zulip.zerver_subscription s
                          WHERE s.recipient_id=m.recipient_id ORDER BY s.user_profile_id) AS members,
                    m.sender_id::bigint AS sender,recipient.type_id::bigint AS personal_recipient,
                    u.message_content_in_email_notifications AND r.message_content_allowed_in_email_notifications AS preview,
                    (u.is_active AND NOT u.is_bot AND NOT r.deactivated
                     AND m.realm_id=r.id AND um.flags&1=0 AND NOT muted.yes
                     AND CASE WHEN n.trigger='direct_message' THEN u.enable_offline_email_notifications
                         WHEN n.trigger IN ('stream_email_notify','followed_topic_email_notify')
                             THEN COALESCE(subscription.active AND NOT stream.deactivated,false)
                         ELSE u.enable_offline_email_notifications
                             AND COALESCE(subscription.active AND NOT stream.deactivated,false) END) AS eligible
             FROM zulip.zerver_scheduledmessagenotificationemail n
             JOIN zulip.zerver_userprofile u ON u.id=n.user_profile_id
             JOIN zulip.zerver_realm r ON r.id=u.realm_id
             JOIN zulip.zerver_message m ON m.id=n.message_id
             JOIN zulip.zerver_recipient recipient ON recipient.id=m.recipient_id
             LEFT JOIN zulip.zerver_usermessage um ON um.message_id=m.id AND um.user_profile_id=u.id
             LEFT JOIN zulip.zerver_namedusergroup named ON named.usergroup_ptr_id=n.mentioned_user_group_id
                  AND named.realm_id=r.id
             LEFT JOIN zulip.zerver_stream stream ON stream.recipient_id=m.recipient_id
             LEFT JOIN zulip.zerver_subscription subscription ON subscription.recipient_id=m.recipient_id
                 AND subscription.user_profile_id=u.id
             CROSS JOIN LATERAL (SELECT EXISTS(SELECT 1 FROM zulip.zerver_muteduser mu
                  WHERE mu.user_profile_id=u.id AND mu.muted_user_id=m.sender_id) AS yes) muted
             WHERE n.user_profile_id=$1 AND n.trigger=ANY($2) AND n.scheduled_timestamp<=statement_timestamp()
             ORDER BY m.id,n.id LIMIT 30 FOR UPDATE OF n SKIP LOCKED",
            &[&user,&TRIGGERS],
        ).await?;
        let Some(first) = rows.first() else {
            return Ok(Some(user));
        };
        let realm = first.try_get("realm")?;
        let mut ids = Vec::new();
        let mut body = String::new();
        let mut last_message = None;
        let mut first_conversation = None;
        let mut multiple_conversations = false;
        for row in rows.iter() {
            if row.try_get::<_, Option<bool>>("eligible")? != Some(true) {
                ids.push(row.try_get::<_, i64>(0)?);
                continue;
            }
            let Some(origin) = settings.origins.get(&realm) else {
                continue;
            };
            if row.try_get::<_, &str>("default_language")? != "en" {
                continue;
            }
            let message: i32 = row.try_get("message_id")?;
            let kind: i16 = row.try_get("type")?;
            let link = match kind {
                2 => {
                    let channel: i64 = row.try_get("channel")?;
                    let channel_name: &str = row.try_get("channel_name")?;
                    let topic: &str = row.try_get("subject")?;
                    format!(
                        "channel/{}/topic/{}",
                        encode_channel(channel, channel_name, false),
                        encode_hash_component(topic)
                    )
                }
                1 => encode_user_ids(
                    vec![row.try_get("sender")?, row.try_get("personal_recipient")?],
                    true,
                ),
                3 => encode_user_ids(row.try_get("members")?, true),
                _ => continue,
            };
            ids.push(row.try_get::<_, i64>(0)?);
            if last_message == Some(message) {
                continue;
            }
            last_message = Some(message);
            let key = match kind {
                1 => {
                    let original_sender: i64 = row.try_get("sender")?;
                    let other = if original_sender == i64::from(user) {
                        row.try_get("personal_recipient")?
                    } else {
                        original_sender
                    };
                    (kind, other, String::new())
                }
                2 => {
                    let channel: i64 = row.try_get("channel")?;
                    (
                        kind,
                        channel,
                        row.try_get::<_, &str>("subject")?.to_lowercase(),
                    )
                }
                _ => (
                    kind,
                    i64::from(row.try_get::<_, i32>("recipient_id")?),
                    String::new(),
                ),
            };
            match &first_conversation {
                None => first_conversation = Some((key, message)),
                Some((first, _)) if *first != key => multiple_conversations = true,
                _ => {}
            }
            if row.try_get("preview")? {
                if let Some(group) = row.try_get::<_, Option<&str>>("mentioned_group")? {
                    writeln!(body, "You were mentioned in the {group} user group.")?;
                }
                let content: &str = row.try_get("content")?;
                let preview: String = content.chars().take(500).collect();
                writeln!(body, "{preview}")?;
            }
            writeln!(body, "<{origin}/#narrow/{link}/near/{message}>\n")?;
        }
        if !body.is_empty() {
            let realm_name: &str = first.try_get("realm_name")?;
            let reply_to = match (settings.reply_pattern, first_conversation) {
                (Some(pattern), Some((_, message))) if !multiple_conversations => {
                    Some(store_reply_address(&tx, pattern, user, message).await?)
                }
                _ => None,
            };
            deliver(
                TextEmail {
                    recipient: first.try_get("delivery_email")?,
                    subject: format!(
                        "Unread messages in {}",
                        realm_name.replace(['\r', '\n'], " ")
                    ),
                    body: format!("You have unread messages on Zulip.\n\n{body}"),
                },
                reply_to,
            )
            .await?;
        }
        if !ids.is_empty() {
            tx.execute(
                "DELETE FROM zulip.zerver_scheduledmessagenotificationemail WHERE id=ANY($1)",
                &[&ids],
            )
            .await?;
        }
        tx.commit().await?;
        Ok(Some(user))
    }

    async fn store_reply_address(
        tx: &Transaction<'_>,
        pattern: &str,
        user: i32,
        message: i32,
    ) -> Result<String, Box<dyn Error>> {
        let Some((local, domain)) = pattern.split_once('@') else {
            return Err("Invalid notification reply address pattern".into());
        };
        let Some((prefix, suffix)) = local.split_once("%s") else {
            return Err("Invalid notification reply address pattern".into());
        };
        if prefix.contains('%')
            || suffix.contains('%')
            || domain.is_empty()
            || domain.contains(['@', '%'])
            || !pattern.bytes().all(|byte| byte.is_ascii_graphic())
        {
            return Err("Invalid notification reply address pattern".into());
        }
        for _ in 0..3 {
            let mut token = String::with_capacity(34);
            token.push_str("mm");
            for byte in rand::random::<[u8; 16]>() {
                write!(token, "{byte:02x}")?;
            }
            let address = format!("{prefix}{token}{suffix}@{domain}");
            if address.len() > 254 || address.parse::<lettre::Address>().is_err() {
                return Err("Invalid notification reply address pattern".into());
            }
            let inserted = tx
                .execute(
                    "INSERT INTO zulip.zerver_missedmessageemailaddress
                 (email_token,\"timestamp\",times_used,message_id,user_profile_id)
                 VALUES ($1,clock_timestamp(),0,$2,$3) ON CONFLICT DO NOTHING",
                    &[&token, &message, &user],
                )
                .await?;
            if inserted == 1 {
                return Ok(address);
            }
        }
        Err("Could not allocate notification reply address".into())
    }
}

#[cfg(feature = "native-email-worker")]
pub(crate) use delivery::watch;

#[cfg(all(test, feature = "http"))]
mod tests {
    use std::collections::BTreeMap;

    use serde_json::json;

    use super::{RecipientNotification, due_recipients as scheduled_recipients};

    fn due_recipients(notice: &serde_json::Value) -> Option<(i32, BTreeMap<i32, &'static str>)> {
        scheduled_recipients(notice).map(|(message, due)| {
            (
                message,
                due.into_iter()
                    .map(|(user, notification)| (user, notification.trigger))
                    .collect(),
            )
        })
    }

    #[test]
    fn group_mention_preserves_the_notification_group() {
        let notice = json!({
            "event":{"type":"message","message":71,"disable_external_notifications":false,
                "message_dict":{"type":"stream","sender_id":1},"presence_idle_user_ids":[2,3]},
            "users":[{"id":2,"flags":["mentioned"],"mentioned_user_group_id":19},
                     {"id":3,"flags":["mentioned"],"mentioned_user_group_id":null}]
        });
        assert_eq!(
            scheduled_recipients(&notice),
            Some((
                71,
                BTreeMap::from([
                    (
                        2,
                        RecipientNotification {
                            trigger: "mentioned",
                            group: Some(19)
                        }
                    ),
                    (3, RecipientNotification::new("mentioned")),
                ])
            ))
        );
    }

    #[test]
    fn wildcard_emails_use_recipient_flags_and_prefer_followed_topics() {
        let notice = serde_json::json!({
            "event":{
                "type":"message", "message":17, "disable_external_notifications":false,
                "message_dict":{"type":"stream", "sender_id":1},
                "presence_idle_user_ids":[2,3,4,5,6,7],
                "topic_wildcard_mention_in_followed_topic_user_ids":[2,6],
                "stream_wildcard_mention_in_followed_topic_user_ids":[3,6],
                "topic_wildcard_mention_user_ids":[2,4,6],
                "stream_wildcard_mention_user_ids":[2,3,4,5,6,7],
                "dm_mention_email_disabled_user_ids":[5], "stream_email_user_ids":[5]
            },
            "users":[
                {"id":2,"flags":["topic_wildcard_mentioned","stream_wildcard_mentioned"]},
                {"id":3,"flags":["stream_wildcard_mentioned"]},
                {"id":4,"flags":["topic_wildcard_mentioned","stream_wildcard_mentioned"]},
                {"id":5,"flags":["stream_wildcard_mentioned"]},
                {"id":6,"flags":["mentioned","topic_wildcard_mentioned","stream_wildcard_mentioned"]},
                {"id":7,"flags":[]}
            ]
        });
        assert_eq!(
            due_recipients(&notice),
            Some((
                17,
                BTreeMap::from([
                    (2, "topic_wildcard_mentioned_in_followed_topic"),
                    (3, "stream_wildcard_mentioned_in_followed_topic"),
                    (4, "topic_wildcard_mentioned"),
                    (5, "stream_email_notify"),
                    (6, "mentioned"),
                ])
            ))
        );
    }

    #[test]
    fn direct_notifications_require_an_idle_recipient_with_email_enabled() {
        let notice = json!({
            "event": {"type":"message", "message":10, "message_dict":{"type":"private","sender_id":1},
                "disable_external_notifications":false, "presence_idle_user_ids":[1,2,3,4,5,8],
                "muted_sender_user_ids":[3],"all_bot_user_ids":[4],"dm_mention_email_disabled_user_ids":[5]},
            "users":[1,{"id":2},3,4,5,6]
        });
        let (message, recipients) = due_recipients(&notice).unwrap();
        assert_eq!(message, 10);
        assert_eq!(
            recipients.into_iter().collect::<Vec<_>>(),
            [(2, "direct_message")]
        );
    }

    #[test]
    fn channel_mentions_respect_email_preferences() {
        let notice = json!({
            "event":{"type":"message", "message":2, "message_dict":{"type":"stream","sender_id":1},
                "disable_external_notifications":false,"presence_idle_user_ids":[1,2,3,4],
                "stream_email_user_ids":[2,3], "dm_mention_email_disabled_user_ids":[3]},
            "users":[{"id":2, "flags":["mentioned"]},{"id":3,"flags":["mentioned"]},
                {"id":4,"flags":["mentioned"]}]
        });
        let (_, recipients) = due_recipients(&notice).unwrap();
        assert_eq!(
            recipients.into_iter().collect::<Vec<_>>(),
            [
                (2, "mentioned"),
                (3, "stream_email_notify"),
                (4, "mentioned")
            ]
        );
    }

    #[test]
    fn followed_topic_overrides_channel_and_internal_messages_are_silent() {
        let mut notice = json!({
            "event":{"type":"message", "message":2, "message_dict":{"type":"stream","sender_id":1},
                "disable_external_notifications":false, "presence_idle_user_ids":[1,2,3,5],
                "stream_email_user_ids":[1,2,3,4], "followed_topic_email_user_ids":[2,4]},
            "users":[1,2,3,4,5]
        });
        let (_, recipients) = due_recipients(&notice).unwrap();
        assert_eq!(
            recipients.into_iter().collect::<Vec<_>>(),
            [
                (2, "followed_topic_email_notify"),
                (3, "stream_email_notify")
            ]
        );
        notice["event"]["disable_external_notifications"] = json!(true);
        assert!(due_recipients(&notice).is_none());
    }
}
