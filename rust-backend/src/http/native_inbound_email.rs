//! Deliver channel email and notification replies from a trusted mail relay.

mod notification_reply;
mod wire;

use wire::{Email, channel_address, missed_message_token};

use super::{
    ActivityConfig, ChannelEmailConfig, RateLimitConfig, ScheduledWriteConfig,
    activity::{ActivityPublisher, resolve_client},
    channel_send,
    message_send::{AttachmentUse, Input, Target, prepare_send_body},
    rate_limit::RateLimiter,
    scheduled_permissions::{self, Decision},
};
use crate::{draft_text::normalize_body, postgres_connection};

const CLIENT: &str = "Internal";
pub const MAX_EMAIL_BYTES: usize = 512 * 1024;
pub const MAX_ENVELOPE_BYTES: usize = 384;

pub struct Envelope<'a> {
    recipient: &'a str,
    delivery_id: &'a str,
}

impl<'a> Envelope<'a> {
    pub fn parse(line: &'a [u8]) -> Option<Self> {
        let (recipient, delivery_id) = std::str::from_utf8(line)
            .ok()?
            .trim_end_matches('\r')
            .split_once(' ')?;
        if recipient.len() > 254
            || delivery_id.is_empty()
            || delivery_id.len() > 128
            || !delivery_id.bytes().all(|byte| byte.is_ascii_graphic())
        {
            return None;
        }
        Some(Self {
            recipient,
            delivery_id,
        })
    }
}

type DeliveryError = Box<dyn std::error::Error + Send + Sync>;

pub struct RelayConfig<'a> {
    pub broker: ActivityConfig<'a>,
    pub gateway: &'a ChannelEmailConfig,
    pub rate_limit: RateLimitConfig<'a>,
    pub locale: Option<&'a std::path::Path>,
}

pub enum Delivery {
    Accepted,
    Rejected,
    RateLimited,
}

/// Deliver one channel email from the envelope recipient and RFC 5322 message.
pub async fn deliver(
    database: &str,
    config: &ScheduledWriteConfig,
    relay: RelayConfig<'_>,
    envelope: Envelope<'_>,
    raw: &[u8],
) -> Result<Delivery, DeliveryError> {
    let RelayConfig {
        broker,
        gateway,
        rate_limit,
        locale,
    } = relay;
    gateway.validate()?;
    if raw.len() > MAX_EMAIL_BYTES {
        return Ok(Delivery::Rejected);
    }
    if let Some(token) = missed_message_token(&gateway.pattern, envelope.recipient) {
        return notification_reply::deliver(
            database,
            config,
            broker,
            token,
            envelope.delivery_id,
            raw,
        )
        .await;
    }
    let Some((token, options)) = channel_address(&gateway.pattern, envelope.recipient) else {
        return Ok(Delivery::Rejected);
    };
    let Ok(email) = Email::parse(raw, options) else {
        return Ok(Delivery::Rejected);
    };
    let limiter = RateLimiter::connect(rate_limit)
        .await
        .map_err(|error| error.to_string())?;
    let database = postgres_connection::local_config(database, "native channel email")
        .map_err(|error| error.to_string())?;
    let mut database = postgres_connection::open(&database, false).await?;
    let client = resolve_client(&database, CLIENT).await?;
    let tx = database.transaction().await?;
    let Some(target) = tx
        .query_opt(
            "SELECT address.id, address.realm_id, address.channel_id, address.sender_id, address.creator_id,
                    sender.is_bot AND lower(sender.delivery_email)=lower($2) AS gateway_sender,
                    stream.topics_policy, realm.default_language, realm.string_id
             FROM zulip.zerver_channelemailaddress address
             JOIN zulip.zerver_stream stream ON stream.id=address.channel_id
               AND stream.realm_id=address.realm_id AND NOT stream.deactivated
             JOIN zulip.zerver_realm realm ON realm.id=address.realm_id AND NOT realm.deactivated
             JOIN zulip.zerver_userprofile sender ON sender.id=address.sender_id
               AND sender.is_active AND NOT sender.is_deleted AND NOT sender.is_mirror_dummy
             WHERE address.email_token=$1 AND NOT address.deactivated
               AND (sender.realm_id=address.realm_id
                    OR (sender.is_bot AND lower(sender.delivery_email)=lower($2)))
             FOR NO KEY UPDATE OF stream",
            &[&token, &gateway.gateway.trim()],
        )
        .await?
    else {
        return Ok(Delivery::Rejected);
    };
    let stream: i64 = target.try_get("channel_id")?;
    let realm: i32 = target.try_get("realm_id")?;
    let sender: i32 = target.try_get("sender_id")?;
    let gateway_sender: bool = target.try_get("gateway_sender")?;
    let actor = if gateway_sender {
        let Some(creator) = target.try_get::<_, Option<i32>>("creator_id")? else {
            return Ok(Delivery::Rejected);
        };
        creator
    } else {
        sender
    };
    let Some(origin) = config.realm_urls.get(&realm) else {
        return Ok(Delivery::Rejected);
    };
    let language: &str = target.try_get("default_language")?;
    let realm_name: String = target.try_get("string_id")?;
    let locales = locale
        .map(super::locale::Locales::load)
        .transpose()
        .map_err(|error| error.to_string())?
        .unwrap_or_default();
    let default_topic = locales.gettext(language, "Email with no subject");
    let empty_topic = target.try_get::<_, i16>("topics_policy")? == 4;
    let Ok((topic, content)) = email.prepare(empty_topic, default_topic, config.max_message_length)
    else {
        return Ok(Delivery::Rejected);
    };
    let Ok(content) = normalize_body(&content, config.max_message_length) else {
        return Ok(Delivery::Rejected);
    };
    let address: i64 = target.try_get("id")?;
    if tx
        .query_opt(
            "SELECT id FROM zulip.zerver_channelemailaddress
         WHERE id=$1 AND NOT deactivated FOR SHARE",
            &[&address],
        )
        .await?
        .is_none()
    {
        return Ok(Delivery::Rejected);
    }
    let receipt = tx
        .execute(
            "INSERT INTO zulip.native_channel_email_delivery (address_id, delivery_id)
             VALUES ($1, $2) ON CONFLICT DO NOTHING",
            &[&address, &envelope.delivery_id],
        )
        .await?;
    if receipt == 0 {
        return Ok(Delivery::Accepted);
    }
    let target = channel_send::Target::for_stream_id(stream, topic.clone());
    let input = Input::internal(
        content.into_owned(),
        Target::Channel(channel_send::Target::for_stream_id(stream, topic.clone())),
    );
    let prepared = if gateway_sender {
        let mut alert = None;
        if !matches!(
            scheduled_permissions::channel(&tx, actor, realm, stream, &topic, false, &mut alert)
                .await?,
            Decision::Checked(_)
        ) || alert.is_some()
        {
            return Ok(Delivery::Rejected);
        }
        let Some(rendered) = prepare_send_body(
            &tx,
            config,
            realm,
            sender,
            &input.content,
            origin,
            AttachmentUse::Disabled,
        )
        .await?
        else {
            return Ok(Delivery::Rejected);
        };
        target
            .prepare_report(tx, config, sender, realm, rendered.body)
            .await?
    } else {
        target.prepare(tx, config, sender, realm, &input).await?
    };
    let Some(message) = prepared else {
        return Ok(Delivery::Rejected);
    };
    if limiter
        .check_channel_email(&realm_name)
        .await?
        .retry_after
        .is_some()
    {
        return Ok(Delivery::RateLimited);
    }
    let cache = config
        .send_cache
        .as_ref()
        .ok_or("No channel email message cache")?;
    let activity =
        ActivityPublisher::connect(broker, true, false, false, None, None, (false, false))
            .await
            .map_err(|error| error.to_string())?;
    message
        .send(&input, (client, CLIENT), cache, &activity)
        .await?;
    Ok(Delivery::Accepted)
}
