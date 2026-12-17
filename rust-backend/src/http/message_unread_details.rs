use std::collections::HashMap;

use serde_json::{Map, Value, json};
use tokio_postgres::{Error, Transaction};

use super::unicode_lowercase::UnicodeLowercase;

const MENTIONED: i64 = 1 << 3;
const WILDCARD_MENTIONED: i64 = (1 << 4) | (1 << 5);

pub(super) async fn collect(
    transaction: &Transaction<'_>,
    user: i32,
    realm: i32,
    messages: &[i32],
    lowercase: &UnicodeLowercase,
) -> Result<Map<String, Value>, Error> {
    if messages.is_empty() {
        return Ok(Map::new());
    }
    let rows = transaction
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
                WHERE own.user_profile_id = $1 AND own.message_id = ANY($3)
                  AND own.message_id >= realm.first_visible_message_id
                  AND sub.active IS DISTINCT FROM false
                ORDER BY m.id DESC
                LIMIT 50000
            )
            SELECT recent.*, ARRAY(
                SELECT user_profile_id FROM zulip.zerver_subscription
                WHERE recent.type = 3 AND recipient_id = recent.recipient_id AND user_profile_id <> $1
                ORDER BY user_profile_id
            ) AS others
            FROM recent ORDER BY id",
            &[&user, &realm, &messages],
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
        for row in transaction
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
    let mut details = Map::new();
    for row in rows {
        let flags: i64 = row.try_get("flags")?;
        let (mut detail, unmuted) = match row.try_get::<_, i16>("type")? {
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
                    json!({"type": "stream", "stream_id": channel, "topic": topic, "unmuted_stream_msg": unmuted}),
                    unmuted,
                )
            }
            3 => {
                let others: Vec<i32> = row.try_get("others")?;
                (json!({"type": "private", "user_ids": others}), true)
            }
            _ => continue,
        };
        if flags & MENTIONED != 0 || (unmuted && flags & WILDCARD_MENTIONED != 0) {
            detail["mentioned"] = json!(true);
        }
        let id: i32 = row.try_get("id")?;
        details.insert(id.to_string(), detail);
    }
    Ok(details)
}
