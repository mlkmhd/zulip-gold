//! The internal notification DM sent when a bot targets a missing or empty channel.
//! Keep preparation read-only until quota and delivery time checks succeed.
use std::{net::SocketAddr, sync::Arc};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha1_smol::Sha1;
use tokio_postgres::{Error, Row, Transaction};

use super::{
    ScheduledWriteConfig,
    activity::ActivityPublisher,
    dm_recipient::group_recipient,
    locale::Locales,
    scheduled_body::{Body, Linkifiers},
    scheduled_recipients::set_order,
};
use crate::{draft_recipients::is_cross_realm_bot, memcached};

type SendError = Box<dyn std::error::Error + Send + Sync>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BotAlertConfig {
    notification_bot: String,
    offline_threshold_secs: i32,
    address: SocketAddr,
    cache_prefix: String,
    key_prefixes: Vec<String>,
}

impl BotAlertConfig {
    pub(super) fn validate(&self) -> Result<(), &'static str> {
        if self.notification_bot.is_empty()
            || self.offline_threshold_secs <= 0
            || !self.address.ip().is_loopback()
            || self.address.port() == 0
            || !self.key_prefixes.contains(&self.cache_prefix)
            || self.key_prefixes.iter().any(|prefix| {
                memcached::validate_key(prefix).is_err()
                    || memcached::validate_key(&format!("{prefix}message_dict:{}", i32::MAX))
                        .is_err()
            })
        {
            return Err("Invalid scheduled bot alert configuration");
        }
        Ok(())
    }
}

pub(super) struct Target {
    pub owner: i32,
    pub channel: Option<String>,
}

pub(super) struct BotAlert {
    config: Arc<BotAlertConfig>,
    realm: i32,
    host: String,
    bot: i32,
    members: [i32; 2],
    client: i32,
    body: Body,
    keys: Vec<String>,
    profiles: Vec<Row>,
    muted: Vec<i32>,
}

const EMPTY: &str = "Your bot {bot_identity} tried to send a message to channel {channel_name}. The channel exists but does not have any subscribers.";
const MISSING: &str = "Your bot {bot_identity} tried to send a message to channel ID {channel_id}, but there is no channel with that ID.";

impl BotAlert {
    pub(super) async fn prepare(
        tx: &Transaction<'_>,
        settings: &ScheduledWriteConfig,
        locales: &Locales,
        rules: &Linkifiers<'_>,
        bot: i32,
        target: Target,
        stream: i64,
    ) -> Result<Option<Self>, Error> {
        let owner = target.owner;
        let (Some(config), Some(bots)) = (&settings.bot_alerts, &settings.cross_realm_bot_emails)
        else {
            return Ok(None);
        };
        let Some(row) = tx
            .query_opt(
                "SELECT b.realm_id, b.email, b.delivery_email, b.api_key, o.default_language,
                    n.id AS notifier, c.id AS client,
                    ARRAY(SELECT user_profile_id FROM zulip.zerver_muteduser WHERE muted_user_id = n.id) AS muted
             FROM zulip.zerver_userprofile b
             JOIN zulip.zerver_userprofile o ON o.id = b.bot_owner_id AND o.realm_id = b.realm_id
             JOIN zulip.zerver_userprofile n ON upper(n.email) = upper($3::text)
             JOIN zulip.zerver_client c ON c.name = 'Internal'
             WHERE b.id = $1 AND o.id = $2 AND NOT o.is_bot AND o.is_active
               AND n.is_bot AND n.is_active",
                &[&bot, &owner, &config.notification_bot],
            )
            .await?
        else {
            return Ok(None);
        };
        let realm: i32 = row.try_get("realm_id")?;
        let Some(origin) = settings.realm_urls.get(&realm) else {
            return Ok(None);
        };
        let email: &str = row.try_get("email")?;
        let delivery: &str = row.try_get("delivery_email")?;
        if is_cross_realm_bot(email, bots)
            || !is_cross_realm_bot(&config.notification_bot, bots)
            || delivery.contains('`')
            || delivery.chars().any(char::is_control)
        {
            return Ok(None);
        }
        let language = row.try_get("default_language")?;
        let content = match &target.channel {
            None => locales
                .gettext(language, MISSING)
                .replace("{channel_id}", &stream.to_string()),
            Some(name) => {
                // get_stream_link_syntax uses a Markdown fallback for these names.
                if name.contains(['`', '>', '*', '&', '[', ']'])
                    || name.contains("$$")
                    || name.contains("{bot_identity}")
                {
                    return Ok(None);
                }
                locales
                    .gettext(language, EMPTY)
                    .replace("{channel_name}", &format!("#**{name}**"))
            }
        }
        .replace("{bot_identity}", &format!("`{delivery}`"));
        let sender: i32 = row.try_get("notifier")?;
        let members = [sender, owner];
        let profiles = tx.query(
            "SELECT u.id, u.email, u.full_name, u.delivery_email, u.realm_id, r.string_id,
                    u.avatar_source, u.avatar_version, u.email_address_visibility, u.is_mirror_dummy,
                    u.enable_online_push_notifications AS online,
                    u.enable_offline_email_notifications AS email_notify,
                    u.enable_offline_push_notifications AS push,
                    (EXISTS (SELECT 1 FROM zulip.zerver_device WHERE user_id = u.id AND push_token_id IS NOT NULL)
                     OR EXISTS (SELECT 1 FROM zulip.zerver_pushdevicetoken WHERE user_id = u.id)) AS device,
                    NOT EXISTS (SELECT 1 FROM zulip.zerver_userpresence WHERE user_profile_id = u.id
                                AND last_active_time >= statement_timestamp() - $2::integer * interval '1 second') AS idle,
                    EXISTS (SELECT 1 FROM zulip.zerver_alertword WHERE user_profile_id = u.id
                            AND strpos(lower($3::text), lower(word)) > 0) AS alert_word
             FROM zulip.zerver_userprofile u JOIN zulip.zerver_realm r ON r.id = u.realm_id
             WHERE u.id = ANY($1) AND NOT r.deactivated ORDER BY u.id",
            &[&&members[..], &config.offline_threshold_secs, &content],
        ).await?;
        if profiles.len() != 2 || profiles.iter().any(|u| u.get::<_, bool>("alert_word")) {
            return Ok(None);
        }
        let Some(mentions) =
            super::scheduled_mentions::Mentions::load(tx, realm, bot, &content, Some(bots)).await?
        else {
            return Ok(None);
        };
        let Some(body) = Body::render_with_rules(
            content,
            Some(origin),
            &Default::default(),
            "",
            &mentions,
            rules,
        ) else {
            return Ok(None);
        };
        if !body.uploads.is_empty()
            || body.html.matches("<a ").count() != usize::from(target.channel.is_some())
        {
            return Ok(None);
        }

        let api_key: &str = row.try_get("api_key")?;
        let hash = |s: &str| Sha1::from(s.trim()).digest().to_string();
        let suffixes = [
            format!("user_profile_by_id:{bot}"),
            format!("user_profile_narrow_by_id:{bot}"),
            format!("user_profile_by_api_key:{api_key}"),
            format!("user_profile:{}:{realm}", hash(email)),
            format!("user_profile_by_delivery_email:{}:{realm}", hash(delivery)),
        ];
        let keys: Vec<_> = config
            .key_prefixes
            .iter()
            .flat_map(|prefix| {
                suffixes
                    .iter()
                    .map(move |suffix| format!("{prefix}{suffix}"))
            })
            .collect();
        let address = config.address;
        if keys.iter().any(|k| memcached::validate_key(k).is_err())
            || !matches!(
                tokio::task::spawn_blocking(move || memcached::ping(address)).await,
                Ok(Ok(true))
            )
        {
            return Ok(None);
        }
        Ok(Some(Self {
            config: config.clone(),
            realm,
            host: origin
                .split_once("://")
                .expect("validated origin")
                .1
                .to_owned(),
            bot,
            members,
            client: row.try_get("client")?,
            body,
            keys,
            profiles,
            muted: set_order(&row.try_get::<_, Vec<i32>>("muted")?).collect(),
        }))
    }

    fn profile(&self, id: i32) -> &Row {
        self.profiles
            .iter()
            .find(|row| row.get::<_, i32>("id") == id)
            .expect("both participants loaded")
    }

    fn event(&self, cached: &CachedMessage<'_>) -> Result<Value, SendError> {
        let [sender, owner] = self.members;
        let bot = self.profile(sender);
        let mut message = serde_json::to_value(cached)?;
        for column in ["full_name", "email", "delivery_email", "avatar_source"] {
            message[format!("sender_{column}")] = json!(bot.try_get::<_, &str>(column)?);
        }
        message["sender_realm_str"] = json!(bot.try_get::<_, &str>("string_id")?);
        message["sender_avatar_version"] = json!(bot.try_get::<_, i16>("avatar_version")?);
        message["sender_email_address_visibility"] =
            json!(bot.try_get::<_, i16>("email_address_visibility")?);
        message["sender_is_mirror_dummy"] = json!(bot.try_get::<_, bool>("is_mirror_dummy")?);
        message["type"] = json!("private");
        message["display_recipient"] = Value::Array(self.profiles.iter().map(|u| json!({
            "id":u.get::<_,i32>("id"), "email":u.get::<_, &str>("email"),
            "full_name":u.get::<_, &str>("full_name"), "is_mirror_dummy":u.get::<_,bool>("is_mirror_dummy"),
        })).collect());
        let selected = |field: &str, enabled: bool| {
            set_order(&self.members)
                .filter(|&id| self.profile(id).get::<_, bool>(field) == enabled)
                .collect::<Vec<_>>()
        };
        let owner_profile = self.profile(owner);
        let flag = |name: &str| owner_profile.get::<_, bool>(name);
        let idle = !self.muted.contains(&owner)
            && flag("idle")
            && (flag("email_notify") || (flag("push") && flag("device")));
        Ok(json!({
            "message":cached.id, "message_dict":message, "type":"message", "realm_host":self.host,
            "presence_idle_user_ids": if idle {vec![owner]} else {vec![]},
            "online_push_user_ids":selected("online",true),
            "dm_mention_push_disabled_user_ids":selected("push",false),
            "dm_mention_email_disabled_user_ids":selected("email_notify",false),
            "stream_push_user_ids":[], "stream_email_user_ids":[],
            "topic_wildcard_mention_user_ids":[], "stream_wildcard_mention_user_ids":[],
            "followed_topic_push_user_ids":[], "followed_topic_email_user_ids":[],
            "topic_wildcard_mention_in_followed_topic_user_ids":[],
            "stream_wildcard_mention_in_followed_topic_user_ids":[],
            "muted_sender_user_ids":self.muted, "all_bot_user_ids":[sender],
            "push_device_registered_user_ids":selected("device",true),
            "disable_external_notifications":false,
        }))
    }

    pub(super) async fn write<'a>(
        self,
        tx: &Transaction<'_>,
        activity: &'a ActivityPublisher,
    ) -> Result<Notification<'a>, SendError> {
        let [sender, owner] = self.members;
        let sender_queue = activity
            .notification_queue(self.realm, sender)
            .await
            .ok_or("no sender queue")?;
        let owner_queue = activity
            .notification_queue(self.realm, owner)
            .await
            .ok_or("no owner queue")?;
        let mut ids = self.members;
        ids.sort_unstable();
        let recipient = group_recipient(tx, &ids)
            .await?
            .ok_or("missing DM recipient")?;
        let message = tx
            .query_one(
                "INSERT INTO zulip.zerver_message
             (sender_id, recipient_id, realm_id, type, subject, content, rendered_content,
              rendered_content_version, date_sent, sending_client_id,
              has_attachment, has_image, has_link, is_channel_message)
             VALUES ($1,$2,$3,1,chr(7),$4,$5,1,clock_timestamp(),$6,false,false,$7,false)
             RETURNING id, floor(extract(epoch from date_sent))::bigint,
                       (SELECT type_id FROM zulip.zerver_recipient WHERE id = $2)",
                &[
                    &sender,
                    &recipient,
                    &self.realm,
                    &self.body.content,
                    &self.body.html,
                    &self.client,
                    &self.body.html.contains("<a "),
                ],
            )
            .await?;
        let id: i32 = message.try_get(0)?;
        let cached = CachedMessage {
            id,
            sender_id: sender,
            content: &self.body.content,
            recipient_type_id: message.try_get(2)?,
            recipient_type: 3,
            recipient_id: recipient,
            timestamp: message.try_get(1)?,
            client: "Internal",
            subject: "",
            sender_realm_id: self.profile(sender).try_get("realm_id")?,
            topic_links: [],
            rendered_content: &self.body.html,
            is_me_message: false,
            reactions: [],
            submessages: [],
        };
        let event = self.event(&cached)?;
        let bytes = serde_json::to_vec(&cached)?;
        let order: Vec<_> = set_order(&self.members).collect();
        tx.execute(
            "INSERT INTO zulip.zerver_usermessage(user_profile_id,message_id,flags)
             SELECT uid, $2, 2048 + (uid = ANY($3::integer[]))::integer
             FROM unnest($1::integer[]) uid",
            &[&order, &id, &self.muted],
        )
        .await?;
        tx.execute(
            "UPDATE zulip.zerver_userprofile SET last_reminder=clock_timestamp() WHERE id=$1",
            &[&self.bot],
        )
        .await?;

        // Cache updates are immediate. Django's outer edit transaction rolls
        // back the message and discards the on_commit Tornado notification.
        let address = self.config.address;
        let key = format!("{}message_dict:{id}", self.config.cache_prefix);
        tokio::task::spawn_blocking(move || {
            memcached::set_bytes(address, &key, &bytes)?;
            memcached::delete_keys(address, &self.keys)
        })
        .await??;
        Ok(Notification {
            activity,
            event,
            sender_queue,
            owner_queue,
            sender,
            owner,
            muted: self.muted.contains(&owner),
        })
    }
}

pub(super) struct Notification<'a> {
    activity: &'a ActivityPublisher,
    event: Value,
    sender_queue: &'a str,
    owner_queue: &'a str,
    sender: i32,
    owner: i32,
    muted: bool,
}

impl Notification<'_> {
    pub(super) async fn publish(self) -> Result<(), SendError> {
        let Self {
            activity,
            event,
            sender_queue,
            owner_queue,
            sender,
            owner,
            muted,
        } = self;
        let user = |id: i32| {
            let flags = if id == owner && muted {
                vec!["read"]
            } else {
                Vec::new()
            };
            json!({"id":id,"flags":flags,"mentioned_user_group_id":null})
        };
        if sender_queue == owner_queue {
            activity
                .publish(
                    sender_queue,
                    json!({"event":event,"users":[user(sender),user(owner)]}),
                )
                .await?;
        } else {
            for (queue, id) in [(sender_queue, sender), (owner_queue, owner)] {
                activity
                    .publish(queue, json!({"event":event,"users":[user(id)]}))
                    .await?;
            }
        }
        Ok(())
    }
}

// MessageDict's encoded cache uses insertion order. Hydrate only the event
// with current profile information, never the shared cached bytes.
#[derive(Serialize)]
struct CachedMessage<'a> {
    id: i32,
    sender_id: i32,
    content: &'a str,
    recipient_type_id: i32,
    recipient_type: i16,
    recipient_id: i32,
    timestamp: i64,
    client: &'a str,
    subject: &'a str,
    sender_realm_id: i32,
    topic_links: [(); 0],
    rendered_content: &'a str,
    is_me_message: bool,
    reactions: [(); 0],
    submessages: [(); 0],
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_accepts_local_cache_with_valid_active_prefix() {
        let mut config = BotAlertConfig {
            notification_bot: "notify@example.com".into(),
            offline_threshold_secs: 200,
            address: "127.0.0.1:11211".parse().unwrap(),
            cache_prefix: ":1:active:".into(),
            key_prefixes: vec![":1:old:".into()],
        };
        assert!(config.validate().is_err());
        config.key_prefixes.push(config.cache_prefix.clone());
        assert!(config.validate().is_ok());
        config.address = "192.0.2.1:11211".parse().unwrap();
        assert!(config.validate().is_err());
        config.address = "[::1]:11211".parse().unwrap();
        config.key_prefixes.push("invalid key".into());
        assert!(config.validate().is_err());
        config.key_prefixes.pop();
        config.offline_threshold_secs = 0;
        assert!(config.validate().is_err());
    }
}
