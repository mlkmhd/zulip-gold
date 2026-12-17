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
    pub id: i32,
    pub recipients: Vec<i32>,
    pub push_users: Vec<i32>,
    pub events: Vec<Value>,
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
           AND NOT EXISTS(SELECT 1 FROM zulip.zerver_attachment_messages link WHERE link.message_id=m.id)
           AND NOT EXISTS(SELECT 1 FROM zulip.zerver_scheduledmessage scheduled WHERE scheduled.delivered_message_id=m.id)
           AND NOT EXISTS(SELECT 1 FROM zulip.zerver_scheduledmessagenotificationemail reminder WHERE reminder.message_id=m.id)
           AND NOT EXISTS(SELECT 1 FROM zulip.zerver_missedmessageemailaddress missed WHERE missed.message_id=m.id)
           AND NOT EXISTS(SELECT 1 FROM zulip.zerver_onboardingusermessage onboarding WHERE onboarding.message_id=m.id)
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
        Some((
            channel_id,
            row.try_get::<_, String>("name")?,
            row.try_get::<_, Option<i32>>("first_message_id")?,
            topic.to_ascii_lowercase(),
        ))
    } else {
        None
    };
    // Lock receipts before copying them to the archive. A concurrent flag update
    // must finish before the archive selects the saved flags.
    transaction
        .query(
            "SELECT id FROM zulip.zerver_usermessage WHERE message_id=$1 ORDER BY id FOR UPDATE",
            &[&id],
        )
        .await?;
    let mut recipients = message_viewers(&transaction, id, recipient, channel).await?;
    if channel && let Err(index) = recipients.binary_search(&actor) {
        recipients.insert(index, actor);
    }
    let push_users = transaction.query(
        "SELECT own.user_profile_id FROM zulip.zerver_usermessage AS own
         WHERE own.message_id=$1 AND (own.flags & $2::bigint)<>0
           AND (EXISTS(SELECT 1 FROM zulip.zerver_pushdevicetoken legacy WHERE legacy.user_id=own.user_profile_id)
              OR EXISTS(SELECT 1 FROM zulip.zerver_device device WHERE device.user_id=own.user_profile_id AND device.push_token_id IS NOT NULL))
         ORDER BY own.user_profile_id",
        &[&id, &ACTIVE_PUSH],
    ).await?.iter().map(|row| row.try_get(0)).collect::<Result<_, Error>>()?;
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
         FROM zulip.zerver_message WHERE id=$1
         ON CONFLICT (id) DO UPDATE SET archive_transaction_id=excluded.archive_transaction_id",
            &[&id, &archive],
        )
        .await?;
    for (live, archived, fields) in ARCHIVE_RELATED {
        transaction
            .execute(
                &format!(
                    "INSERT INTO zulip.{archived} ({fields}) SELECT {fields} FROM zulip.{live}
                      WHERE message_id=$1 ON CONFLICT (id) DO NOTHING"
                ),
                &[&id],
            )
            .await?;
        transaction
            .execute(
                &format!("DELETE FROM zulip.{live} WHERE message_id=$1"),
                &[&id],
            )
            .await?;
    }
    transaction
        .execute("DELETE FROM zulip.zerver_message WHERE id=$1", &[&id])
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
    let mut events = Vec::new();
    if let Some((channel_id, name, first, topic)) = channel_info {
        if first == Some(id) {
            let new: Option<i32> = transaction
                .query_one(
                    "UPDATE zulip.zerver_stream SET first_message_id=(
                    SELECT min(id) FROM zulip.zerver_message WHERE realm_id=$2 AND recipient_id=$3
                 ) WHERE id=$1 RETURNING first_message_id",
                    &[&channel_id, &realm, &recipient],
                )
                .await?
                .try_get(0)?;
            events.push(
                json!({"type":"stream", "op":"update", "stream_id":channel_id,
                "name":name, "property":"first_message_id", "value":new}),
            );
        }
        events.push(
            json!({"type":"delete_message", "message_ids":[id], "message_type":"stream",
            "stream_id":channel_id, "topic":topic}),
        );
    } else {
        events.push(json!({"type":"delete_message", "message_ids":[id], "message_type":"private"}));
    }
    Ok(Some(Prepared {
        transaction,
        id,
        recipients,
        push_users,
        events,
    }))
}
