use std::collections::BTreeMap;

use serde_json::{Value, json};
use tokio_postgres::{Error, Transaction, error::SqlState};

use super::{
    message_access::VISIBLE_MESSAGE, message_access::message_viewers,
    message_read_write::ACTIVE_PUSH,
};

const ARCHIVE_RELATED: [(&str, &str, &str); 3] = [
    (
        "zerver_usermessage",
        "zerver_archivedusermessage",
        "id, flags, message_id, user_profile_id",
    ),
    (
        "zerver_reaction",
        "zerver_archivedreaction",
        "id, emoji_name, reaction_type, emoji_code, message_id, user_profile_id",
    ),
    (
        "zerver_submessage",
        "zerver_archivedsubmessage",
        "id, msg_type, content, message_id, sender_id",
    ),
];

pub(super) struct Prepared<'a> {
    pub transaction: Transaction<'a>,
    pub push_removals: BTreeMap<i32, Vec<i32>>,
    pub events: Vec<Event>,
}

pub(super) struct Event {
    pub recipients: Vec<i32>,
    pub payload: Value,
}

pub(super) struct Channel {
    pub id: i64,
    pub name: String,
    pub first: Option<i32>,
    pub topic_for_event: String,
}

pub(super) struct Archived {
    pub push_removals: BTreeMap<i32, Vec<i32>>,
    pub audience: Vec<i32>,
}

pub(super) async fn prepare<'a>(
    transaction: Transaction<'a>,
    actor: i32,
    realm: i32,
    id: i32,
) -> Result<Option<Prepared<'a>>, Error> {
    static STATEMENT: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
        format!("{VISIBLE_MESSAGE}
        SELECT m.recipient_id, m.is_channel_message, m.subject, channel.id AS channel_id
          FROM visible
          JOIN zulip.zerver_message m ON m.id=visible.id
          JOIN zulip.zerver_userprofile sender ON sender.id=m.sender_id
          JOIN actor ON actor.id=visible.viewer_id
          JOIN zulip.zerver_realm r ON r.id=actor.realm_id
          LEFT JOIN zulip.zerver_stream channel ON m.is_channel_message AND channel.recipient_id=m.recipient_id
         WHERE m.realm_id=$2 AND NOT r.deactivated AND actor.role<>600
           AND (NOT m.is_channel_message OR NOT channel.deactivated)
           AND (
              EXISTS(SELECT 1 FROM member_groups g WHERE g.id IN (r.can_delete_any_message_group_id, channel.can_delete_any_message_group_id))
              OR ((m.sender_id=$1 OR sender.bot_owner_id=$1)
                  AND EXISTS(SELECT 1 FROM member_groups g WHERE g.id IN (r.can_delete_own_message_group_id, channel.can_delete_own_message_group_id))
                  AND (r.message_content_delete_limit_seconds IS NULL OR clock_timestamp() <=
                       m.date_sent + r.message_content_delete_limit_seconds * interval '1 second'))
           )
         FOR UPDATE OF m")
    });
    let Some(row) = transaction
        .query_opt(STATEMENT.as_str(), &[&actor, &realm, &i64::from(id)])
        .await?
    else {
        return Ok(None);
    };
    let recipient: i32 = row.try_get("recipient_id")?;
    let channel: bool = row.try_get("is_channel_message")?;
    let channel_info = if channel {
        let channel_id: i64 = row.try_get("channel_id")?;
        let topic: &str = row.try_get("subject")?;
        if !topic.is_ascii() {
            return Ok(None);
        }
        // Serialize first-message updates with sends and other deletions.
        let row = match transaction
            .query_opt(
                "SELECT name, first_message_id FROM zulip.zerver_stream
             WHERE id=$1 AND realm_id=$2 AND NOT deactivated FOR NO KEY UPDATE NOWAIT",
                &[&channel_id, &realm],
            )
            .await
        {
            Ok(row) => row,
            Err(error) if error.code() == Some(&SqlState::LOCK_NOT_AVAILABLE) => return Ok(None),
            Err(error) => return Err(error),
        };
        let Some(row) = row else { return Ok(None) };
        if transaction
            .query_opt(STATEMENT.as_str(), &[&actor, &realm, &i64::from(id)])
            .await?
            .is_none()
        {
            return Ok(None);
        }
        Some(Channel {
            id: channel_id,
            name: row.try_get("name")?,
            first: row.try_get("first_message_id")?,
            topic_for_event: topic.to_ascii_lowercase(),
        })
    } else {
        None
    };
    let ids = [id];
    let Some(archived) = archive(&transaction, actor, realm, &ids, recipient, channel).await?
    else {
        return Ok(None);
    };
    let events = deletion_events(
        &transaction,
        realm,
        recipient,
        &ids,
        channel_info,
        archived.audience,
    )
    .await?;
    Ok(Some(Prepared {
        transaction,
        push_removals: archived.push_removals,
        events,
    }))
}

pub(super) async fn archive(
    transaction: &Transaction<'_>,
    actor: i32,
    realm: i32,
    ids: &[i32],
    recipient: i32,
    channel: bool,
) -> Result<Option<Archived>, Error> {
    let ordinary: bool = transaction.query_one(
        "SELECT TRUE
           AND NOT EXISTS(SELECT 1 FROM zulip.zerver_attachment_messages link WHERE link.message_id=ANY($1))
           AND NOT EXISTS(SELECT 1 FROM zulip.zerver_scheduledmessage scheduled WHERE scheduled.delivered_message_id=ANY($1))
           AND NOT EXISTS(SELECT 1 FROM zulip.zerver_scheduledmessagenotificationemail reminder WHERE reminder.message_id=ANY($1))
           AND NOT EXISTS(SELECT 1 FROM zulip.zerver_missedmessageemailaddress missed WHERE missed.message_id=ANY($1))
           AND NOT EXISTS(SELECT 1 FROM zulip.zerver_onboardingusermessage onboarding WHERE onboarding.message_id=ANY($1))
        ",
        &[&ids],
    ).await?.try_get(0)?;
    if !ordinary {
        return Ok(None);
    }
    // Lock receipts before copying them to the archive. A concurrent flag update
    // must finish before the archive selects the saved flags.
    transaction.query(
        "SELECT id FROM zulip.zerver_usermessage WHERE message_id=ANY($1) ORDER BY id FOR UPDATE",
        &[&ids],
    ).await?;
    let mut audience = message_viewers(transaction, ids, recipient, channel).await?;
    if channel && let Err(i) = audience.binary_search(&actor) {
        audience.insert(i, actor);
    }
    let mut push_removals = BTreeMap::<i32, Vec<i32>>::new();
    for row in transaction.query(
        "SELECT own.user_profile_id, own.message_id FROM zulip.zerver_usermessage AS own
         WHERE own.message_id=ANY($1) AND (own.flags & $2::bigint)<>0
           AND (EXISTS(SELECT 1 FROM zulip.zerver_pushdevicetoken legacy WHERE legacy.user_id=own.user_profile_id)
              OR EXISTS(SELECT 1 FROM zulip.zerver_device device WHERE device.user_id=own.user_profile_id AND device.push_token_id IS NOT NULL))
         ORDER BY own.user_profile_id, own.message_id",
        &[&ids, &ACTIVE_PUSH],
    ).await? {
        push_removals.entry(row.try_get(0)?).or_default().push(row.try_get(1)?);
    }
    let archive: i64 = transaction
        .query_one(
            "INSERT INTO zulip.zerver_archivetransaction
            (timestamp, restored, restored_timestamp, type, realm_id, protect_from_deletion)
         VALUES (clock_timestamp(), false, NULL, 2, $1, false) RETURNING id",
            &[&realm],
        )
        .await?
        .try_get(0)?;
    transaction
        .execute(
            "INSERT INTO zulip.zerver_archivedmessage
            (id, type, subject, content, rendered_content, rendered_content_version, date_sent,
             last_edit_time, edit_history, has_attachment, has_image, has_link, sender_id,
             sending_client_id, realm_id, recipient_id, is_channel_message, archive_transaction_id)
         SELECT id, type, subject, content, rendered_content, rendered_content_version, date_sent,
                last_edit_time, edit_history, has_attachment, has_image, has_link, sender_id,
                sending_client_id, realm_id, recipient_id, is_channel_message, $2
         FROM zulip.zerver_message WHERE id=ANY($1)
         ON CONFLICT (id) DO UPDATE SET archive_transaction_id=excluded.archive_transaction_id",
            &[&ids, &archive],
        )
        .await?;
    for (live, archived, fields) in ARCHIVE_RELATED {
        transaction
            .execute(
                &format!(
                    "INSERT INTO zulip.{archived} ({fields}) SELECT {fields} FROM zulip.{live}
                      WHERE message_id=ANY($1) ON CONFLICT (id) DO NOTHING"
                ),
                &[&ids],
            )
            .await?;
        transaction
            .execute(
                &format!("DELETE FROM zulip.{live} WHERE message_id=ANY($1)"),
                &[&ids],
            )
            .await?;
    }
    transaction
        .execute("DELETE FROM zulip.zerver_message WHERE id=ANY($1)", &[&ids])
        .await?;
    match transaction
        .batch_execute("SET CONSTRAINTS ALL IMMEDIATE")
        .await
    {
        // Other Django models can acquire a reference while a request is in
        // flight. Roll the entire Rust transaction back before trying Django.
        Err(error) if error.code() == Some(&SqlState::FOREIGN_KEY_VIOLATION) => return Ok(None),
        result => result?,
    }
    Ok(Some(Archived {
        push_removals,
        audience,
    }))
}

pub(super) async fn deletion_events(
    tx: &Transaction<'_>,
    realm: i32,
    recipient: i32,
    ids: &[i32],
    channel: Option<Channel>,
    audience: Vec<i32>,
) -> Result<Vec<Event>, Error> {
    let mut events = Vec::new();
    if let Some(channel) = channel {
        if channel
            .first
            .is_some_and(|first| ids.binary_search(&first).is_ok())
        {
            let new: Option<i32> = tx
                .query_one(
                    "UPDATE zulip.zerver_stream SET first_message_id=(
                    SELECT min(id) FROM zulip.zerver_message WHERE realm_id=$2 AND recipient_id=$3
                 ) WHERE id=$1 RETURNING first_message_id",
                    &[&channel.id, &realm, &recipient],
                )
                .await?
                .try_get(0)?;
            events.push(Event {
                recipients: audience.clone(),
                payload: json!({"type":"stream", "op":"update", "stream_id":channel.id,
                    "name":channel.name, "property":"first_message_id", "value":new}),
            });
        }
        events.push(Event {
            recipients: audience,
            payload: json!({"type":"delete_message", "message_ids":ids, "message_type":"stream",
                "stream_id":channel.id, "topic":channel.topic_for_event}),
        });
    } else {
        events.push(Event {
            recipients: audience,
            payload: json!({"type":"delete_message", "message_ids":ids, "message_type":"private"}),
        });
    }
    Ok(events)
}
