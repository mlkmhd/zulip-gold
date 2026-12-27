use std::collections::{BTreeMap, HashMap};

use serde::Serialize;
use serde_json::{Map, Value, json};
use tokio_postgres::{Error, GenericClient};

use super::unicode_lowercase::UnicodeLowercase;

const MENTIONED: i64 = 1 << 3;
const WILDCARD_MENTIONED: i64 = (1 << 4) | (1 << 5);
const MAX_UNREAD_MESSAGES: usize = 50_000;

enum Conversation {
    Channel {
        id: i32,
        topic: String,
        unmuted: bool,
    },
    Direct {
        others: Vec<i32>,
    },
}

struct Detail {
    id: i32,
    conversation: Conversation,
    mentioned: bool,
}

pub(super) async fn collect(
    database: &impl GenericClient,
    user: i32,
    realm: i32,
    messages: &[i32],
    lowercase: &UnicodeLowercase,
) -> Result<Map<String, Value>, Error> {
    if messages.is_empty() {
        return Ok(Map::new());
    }
    let rows = unread_rows(database, user, realm, Some(messages), lowercase).await?;
    Ok(rows
        .into_iter()
        .map(|row| {
            let mut value = match row.conversation {
                Conversation::Channel { id, topic, unmuted } => json!({
                    "type": "stream", "stream_id": id, "topic": topic, "unmuted_stream_msg": unmuted,
                }),
                Conversation::Direct { others } => json!({"type": "private", "user_ids": others}),
            };
            if row.mentioned {
                value["mentioned"] = json!(true);
            }
            (row.id.to_string(), value)
        })
        .collect())
}

async fn unread_rows(
    database: &impl GenericClient,
    user: i32,
    realm: i32,
    messages: Option<&[i32]>,
    lowercase: &UnicodeLowercase,
) -> Result<Vec<Detail>, Error> {
    let rows = database
        .query(
            "WITH recent AS (
                SELECT m.id, m.subject, rec.id AS recipient_id, rec.type, rec.type_id,
                       own.flags::bigint AS flags, COALESCE(sub.is_muted, false) AS muted
                FROM zulip.zerver_usermessage AS own
                JOIN zulip.zerver_message AS m ON m.id = own.message_id
                JOIN zulip.zerver_recipient AS rec ON rec.id = m.recipient_id
                JOIN zulip.zerver_realm AS realm ON realm.id = $2
                LEFT JOIN zulip.zerver_subscription AS sub
                  ON rec.type = 2 AND sub.recipient_id = rec.id AND sub.user_profile_id = $1
                WHERE own.user_profile_id = $1 AND m.realm_id = $2
                  AND (CASE WHEN $3::integer[] IS NULL THEN (own.flags & 1) = 0
                            ELSE own.message_id = ANY($3) END)
                  AND own.message_id >= realm.first_visible_message_id
                  AND sub.active IS DISTINCT FROM false
                ORDER BY own.message_id DESC
                LIMIT $4
            )
            SELECT recent.*, ARRAY(
                SELECT user_profile_id FROM zulip.zerver_subscription
                WHERE recent.type = 3 AND recipient_id = recent.recipient_id AND user_profile_id <> $1
                ORDER BY user_profile_id
            ) AS others
            FROM recent ORDER BY id",
            &[&user, &realm, &messages, &(MAX_UNREAD_MESSAGES as i64)],
        )
        .await?;
    let mut channels = Vec::new();
    for row in &rows {
        if row.try_get::<_, i16>("type")? == 2 {
            channels.push(row.try_get::<_, i32>("recipient_id")?);
        }
    }
    let mut visibility = HashMap::new();
    if !channels.is_empty() {
        for row in database
            .query(
                "SELECT recipient_id, topic_name, visibility_policy FROM zulip.zerver_usertopic
                WHERE user_profile_id = $1 AND recipient_id = ANY($2) ORDER BY id",
                &[&user, &channels],
            )
            .await?
        {
            let topic: &str = row.try_get("topic_name")?;
            visibility.insert(
                (
                    row.try_get::<_, i32>("recipient_id")?,
                    lowercase.lower(topic),
                ),
                row.try_get::<_, i16>("visibility_policy")?,
            );
        }
    }
    let mut details = Vec::with_capacity(rows.len());
    for row in rows {
        let flags: i64 = row.try_get("flags")?;
        let (conversation, unmuted) = match row.try_get::<_, i16>("type")? {
            2 => {
                let topic: &str = row.try_get("subject")?;
                let recipient: i32 = row.try_get("recipient_id")?;
                let channel: i32 = row.try_get("type_id")?;
                let muted: bool = row.try_get("muted")?;
                let policy = visibility
                    .get(&(recipient, lowercase.lower(topic)))
                    .copied()
                    .unwrap_or_default();
                let unmuted = if muted {
                    matches!(policy, 2 | 3)
                } else {
                    policy != 1
                };
                (
                    Conversation::Channel {
                        id: channel,
                        topic: topic.to_owned(),
                        unmuted,
                    },
                    unmuted,
                )
            }
            3 => {
                let others: Vec<i32> = row.try_get("others")?;
                (Conversation::Direct { others }, true)
            }
            _ => continue,
        };
        details.push(Detail {
            id: row.try_get("id")?,
            conversation,
            mentioned: flags & MENTIONED != 0 || (unmuted && flags & WILDCARD_MENTIONED != 0),
        });
    }
    Ok(details)
}

#[derive(Serialize)]
struct ChannelUnread {
    stream_id: i32,
    topic: String,
    unread_message_ids: Vec<i32>,
}

pub(super) async fn snapshot(
    database: &impl GenericClient,
    user: i32,
    realm: i32,
    lowercase: &UnicodeLowercase,
    empty_topic_name: bool,
) -> Result<Value, Error> {
    let rows = unread_rows(database, user, realm, None, lowercase).await?;
    let old_unreads_missing = rows.len() == MAX_UNREAD_MESSAGES;
    let mut streams = BTreeMap::new();
    let mut pms = BTreeMap::<i32, Vec<i32>>::new();
    let mut huddles = BTreeMap::<String, Vec<i32>>::new();
    let mut mentions = Vec::new();
    let mut count = 0;
    for row in rows {
        if row.mentioned {
            mentions.push(row.id);
        }
        match row.conversation {
            Conversation::Channel {
                id,
                mut topic,
                unmuted,
            } => {
                if topic.is_empty() && !empty_topic_name {
                    topic = "general chat".to_owned();
                }
                streams
                    .entry((id, lowercase.lower(&topic)))
                    .or_insert_with(|| ChannelUnread {
                        stream_id: id,
                        topic,
                        unread_message_ids: Vec::new(),
                    })
                    .unread_message_ids
                    .push(row.id);
                count += usize::from(unmuted);
            }
            Conversation::Direct { mut others } => {
                match others.as_slice() {
                    [] => pms.entry(user).or_default().push(row.id),
                    [other] => pms.entry(*other).or_default().push(row.id),
                    _ => {
                        others.insert(others.partition_point(|&id| id < user), user);
                        let member_ids = others
                            .iter()
                            .map(i32::to_string)
                            .collect::<Vec<_>>()
                            .join(",");
                        huddles.entry(member_ids).or_default().push(row.id);
                    }
                }
                count += 1;
            }
        }
    }
    let streams: Vec<_> = streams.into_values().collect();
    let pms: Vec<_> = pms
        .into_iter()
        .map(|(user, ids)| {
            json!({
                "other_user_id": user, "sender_id": user, "unread_message_ids": ids,
            })
        })
        .collect();
    let huddles: Vec<_> = huddles
        .into_iter()
        .map(|(users, ids)| {
            json!({
                "user_ids_string": users, "unread_message_ids": ids,
            })
        })
        .collect();
    Ok(
        json!({"streams": streams, "pms": pms, "huddles": huddles, "mentions": mentions,
        "count": count, "old_unreads_missing": old_unreads_missing}),
    )
}

pub(super) async fn starred(database: &impl GenericClient, user: i32) -> Result<Vec<i32>, Error> {
    database
        .query(
            "SELECT message_id FROM zulip.zerver_usermessage
         WHERE user_profile_id = $1 AND (flags & 2) <> 0 ORDER BY message_id LIMIT 10000",
            &[&user],
        )
        .await?
        .iter()
        .map(|row| row.try_get(0))
        .collect()
}
