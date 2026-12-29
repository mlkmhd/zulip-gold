//! Post replies to an existing missed-message notification address.

use std::path::Path;

use crate::{draft_text::normalize_body, postgres_connection};

use super::{
    CLIENT, Delivery, DeliveryError, uploads,
    wire::{AddressOptions, Email},
};
use crate::http::{
    ActivityConfig, ScheduledWriteConfig,
    activity::{ActivityPublisher, resolve_client},
    channel_send,
    message_send::{AttachmentUse, DirectMode, Input, Prepared, Target},
};

pub(super) async fn deliver(
    database: &str,
    config: &ScheduledWriteConfig,
    broker: ActivityConfig<'_>,
    token: &str,
    delivery_id: &str,
    raw: &[u8],
    attachment_storage: Option<&Path>,
) -> Result<Delivery, DeliveryError> {
    let Ok(email) = Email::parse(raw, AddressOptions::default()) else {
        return Ok(Delivery::Rejected);
    };
    if email.auto_submitted() {
        return Ok(Delivery::Accepted);
    }
    let Ok(attachments) = email.attachments() else {
        return Ok(Delivery::Rejected);
    };

    let database = postgres_connection::local_config(database, "native notification reply")
        .map_err(|error| error.to_string())?;
    let mut database = postgres_connection::open(&database, false).await?;
    let client = resolve_client(&database, CLIENT).await?;
    let tx = database.transaction().await?;
    let Some(address) = tx
        .query_opt(
            "SELECT address.id, account.id AS user_id, account.realm_id,
                    recipient.type, recipient.type_id, recipient.id AS recipient,
                    message.sender_id, message.subject
             FROM zulip.zerver_missedmessageemailaddress address
             JOIN zulip.zerver_userprofile account ON account.id=address.user_profile_id
             JOIN zulip.zerver_realm realm ON realm.id=account.realm_id AND NOT realm.deactivated
             JOIN zulip.zerver_message message ON message.id=address.message_id
                AND message.realm_id=account.realm_id
             JOIN zulip.zerver_recipient recipient ON recipient.id=message.recipient_id
             WHERE address.email_token=$1 AND account.is_active
                AND NOT account.is_bot AND NOT account.is_deleted AND NOT account.is_mirror_dummy
             FOR NO KEY UPDATE OF address",
            &[&token],
        )
        .await?
    else {
        return Ok(Delivery::Rejected);
    };
    let address_id: i64 = address.try_get("id")?;
    let sender: i32 = address.try_get("user_id")?;
    let realm: i32 = address.try_get("realm_id")?;
    if !config.realm_urls.contains_key(&realm) {
        return Ok(Delivery::Rejected);
    }
    let receipt = tx
        .execute(
            "INSERT INTO zulip.native_notification_reply_delivery (address_id, delivery_id)
             VALUES ($1, $2) ON CONFLICT DO NOTHING",
            &[&address_id, &delivery_id],
        )
        .await?;
    if receipt == 0 {
        return Ok(Delivery::Accepted);
    }
    tx.execute(
        "UPDATE zulip.zerver_missedmessageemailaddress SET times_used=times_used+1 WHERE id=$1",
        &[&address_id],
    )
    .await?;

    let Some((tx, uploads)) =
        uploads::prepare_delivery(tx, attachment_storage, realm, (sender, sender), attachments)
            .await?
    else {
        return Ok(Delivery::Rejected);
    };
    let links = uploads
        .as_ref()
        .map(uploads::Uploads::links)
        .unwrap_or_default();
    let Ok(content) = email.prepare_reply(config.max_message_length, &links) else {
        return Ok(Delivery::Rejected);
    };
    let Ok(content) = normalize_body(&content, config.max_message_length) else {
        return Ok(Delivery::Rejected);
    };
    let content = content.into_owned();
    let attachment_use = if uploads.is_some() {
        AttachmentUse::Native
    } else {
        AttachmentUse::Disabled
    };
    let kind: i16 = address.try_get("type")?;
    let target_id: i32 = address.try_get("type_id")?;
    let (message, input) = if kind == 2 {
        let topic: String = address.try_get("subject")?;
        let channel = i64::from(target_id);
        let target = channel_send::Target::for_stream_id(channel, topic.clone());
        let mut input = Input::internal(
            content,
            Target::Channel(channel_send::Target::for_stream_id(channel, topic)),
        );
        input.attachment_use = attachment_use;
        let prepared = target.prepare(tx, config, sender, realm, &input).await?;
        (prepared.map(Prepared::Channel), input)
    } else {
        let participants = match kind {
            1 => {
                let original_sender: i32 = address.try_get("sender_id")?;
                let other = if original_sender == sender {
                    target_id
                } else if target_id == sender {
                    original_sender
                } else {
                    return Ok(Delivery::Rejected);
                };
                vec![other]
            }
            3 => {
                let recipient: i32 = address.try_get("recipient")?;
                let is_member: bool = tx
                    .query_one(
                        "SELECT EXISTS(SELECT 1 FROM zulip.zerver_subscription
                       WHERE recipient_id=$1 AND user_profile_id=$2 AND active)",
                        &[&recipient, &sender],
                    )
                    .await?
                    .try_get(0)?;
                if !is_member {
                    return Ok(Delivery::Rejected);
                }
                tx.query(
                    "SELECT account.id FROM zulip.zerver_subscription membership
                     JOIN zulip.zerver_userprofile account ON account.id=membership.user_profile_id
                     WHERE membership.recipient_id=$1 AND membership.active
                       AND account.realm_id=$2 AND account.id<>$3
                       AND account.is_active AND NOT account.is_deleted
                     ORDER BY account.id",
                    &[&recipient, &realm, &sender],
                )
                .await?
                .iter()
                .map(|row| row.try_get(0))
                .collect::<Result<_, _>>()?
            }
            _ => return Ok(Delivery::Rejected),
        };
        let mut input = Input::internal_direct_to(content, participants.clone());
        input.attachment_use = attachment_use;
        let prepared = input
            .prepare_direct(tx, config, sender, realm, &participants, DirectMode::User)
            .await?;
        (prepared.map(Prepared::Direct), input)
    };
    let Some(message) = message else {
        return Ok(Delivery::Rejected);
    };
    if uploads.as_ref().is_some_and(|uploads| !match &message {
        Prepared::Channel(prepared) => prepared.matches_email_uploads(uploads),
        Prepared::Direct(prepared) => prepared.matches_email_uploads(uploads),
    }) {
        return Ok(Delivery::Rejected);
    }
    let cache = config
        .send_cache
        .as_ref()
        .ok_or("No notification reply message cache")?;
    let activity = ActivityPublisher::connect(
        broker,
        true,
        uploads.is_some(),
        false,
        None,
        None,
        (false, false),
    )
    .await
    .map_err(|error| error.to_string())?;
    match message {
        Prepared::Channel(prepared) => {
            prepared
                .send_with_uploads(&input, (client, CLIENT), cache, &activity, uploads)
                .await?;
        }
        Prepared::Direct(prepared) => {
            prepared
                .send_with_uploads(&input, (client, CLIENT), cache, &activity, uploads)
                .await?;
        }
    }
    Ok(Delivery::Accepted)
}
