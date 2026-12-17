use std::net::SocketAddr;

use serde::Deserialize;
use serde_json::{Value, json};
use tokio_postgres::{Error, Row, Transaction};

use super::{
    ScheduledWriteConfig,
    activity::ActivityPublisher,
    direct_send::{DirectSend, write_receipts},
    dm_recipient::group_recipient,
    form::Form,
    message_render::Snapshot,
    scheduled_body::Body,
    scheduled_recipients::set_order,
};
use crate::{client_defaults::default_read_by_sender, draft_text::normalize_body, memcached};

pub(super) const FIELDS: &[&str] = &[
    "client",
    "type",
    "to",
    "content",
    "read_by_sender",
    "local_id",
    "queue_id",
];

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MessageSendCache {
    address: SocketAddr,
    prefix: String,
}

impl MessageSendCache {
    pub(super) fn validate(&self) -> Result<(), &'static str> {
        if !self.address.ip().is_loopback()
            || self.address.port() == 0
            || self.prefix.is_empty()
            || memcached::validate_key(&format!("{}message_dict:{}", self.prefix, i32::MAX))
                .is_err()
        {
            return Err("Invalid message send cache configuration");
        }
        Ok(())
    }

    async fn warm(&self, id: i32, bytes: Vec<u8>) {
        let address = self.address;
        let key = format!("{}message_dict:{id}", self.prefix);
        match tokio::task::spawn_blocking(move || memcached::set_bytes(address, &key, &bytes)).await
        {
            Ok(Ok(())) => {}
            Ok(Err(error)) => eprintln!("Could not cache newly sent message {id}: {error}"),
            Err(error) => eprintln!("Message cache task failed for {id}: {error}"),
        }
    }
}

pub(super) struct Input {
    content: String,
    recipients: Vec<i32>,
    read: Option<bool>,
    local_id: Option<String>,
    queue_id: Option<String>,
}

impl Input {
    pub fn from_form(form: &Form, limit: usize) -> Option<Self> {
        if !matches!(form.value("type")?, "direct" | "private")
            || [
                "method",
                "sender",
                "forged",
                "time",
                "widget_content",
                "topic",
                "subject",
            ]
            .iter()
            .any(|field| form.value(field).is_some())
        {
            return None;
        }
        let recipients = serde_json::from_str::<Vec<i32>>(form.value("to")?).ok()?;
        let read = form.json_bool("read_by_sender").ok()?;
        let content = normalize_body(form.value("content")?, limit).ok()?;
        if content.contains(['@', '\x02', '\x03']) {
            return None;
        }
        Some(Self {
            content: content.into_owned(),
            recipients,
            read,
            local_id: form.value("local_id").map(str::to_owned),
            queue_id: form.value("queue_id").map(str::to_owned),
        })
    }

    pub async fn prepare<'tx>(
        &self,
        transaction: Transaction<'tx>,
        config: &ScheduledWriteConfig,
        sender: i32,
        realm: i32,
    ) -> Result<Option<Prepared<'tx>>, Error> {
        if self.recipients.is_empty() || self.recipients.iter().any(|id| *id != sender) {
            return Ok(None);
        }
        let Some(origin) = config.realm_urls.get(&realm) else {
            return Ok(None);
        };
        let Some(profile) = transaction
            .query_opt(
                "SELECT u.id, u.email, u.full_name, u.delivery_email, u.realm_id, r.string_id,
                        u.avatar_source, u.avatar_version, u.email_address_visibility,
                        u.is_mirror_dummy, u.enable_online_push_notifications AS online,
                        u.enable_offline_email_notifications AS email_notify,
                        u.enable_offline_push_notifications AS push,
                        (EXISTS (SELECT 1 FROM zulip.zerver_device WHERE user_id = u.id AND push_token_id IS NOT NULL)
                         OR EXISTS (SELECT 1 FROM zulip.zerver_pushdevicetoken WHERE user_id = u.id)) AS device,
                        ARRAY(SELECT user_profile_id FROM zulip.zerver_muteduser WHERE muted_user_id = u.id) AS muted
                 FROM zulip.zerver_userprofile u JOIN zulip.zerver_realm r ON r.id = u.realm_id
                 WHERE u.id = $1 AND r.id = $2 AND u.is_active AND NOT r.deactivated
                   AND NOT u.is_bot AND NOT u.is_mirror_dummy AND NOT u.long_term_idle
                   AND u.role <> 600
                   AND NOT EXISTS (SELECT 1 FROM zulip.zerver_alertword WHERE user_profile_id = u.id)",
                &[&sender, &realm],
            )
            .await?
        else {
            return Ok(None);
        };
        let Some(snapshot) =
            Snapshot::load(&transaction, config, realm, sender, &self.content).await?
        else {
            return Ok(None);
        };
        let rules = snapshot.rules()?;
        let Some(body) = snapshot.render(self.content.clone(), Some(origin), &rules) else {
            return Ok(None);
        };
        if !body.uploads.is_empty() || body.html.contains("<img ") || body.html.contains("<a ") {
            return Ok(None);
        }
        Ok(Some(Prepared {
            transaction,
            origin: origin.clone(),
            body,
            profile,
        }))
    }
}

pub(super) struct Prepared<'a> {
    transaction: Transaction<'a>,
    origin: String,
    body: Body,
    profile: Row,
}

impl Prepared<'_> {
    pub async fn send(
        self,
        input: &Input,
        client: (i32, &str),
        cache: &MessageSendCache,
        activity: &ActivityPublisher,
    ) -> Result<(i32, String), Box<dyn std::error::Error + Send + Sync>> {
        let profile = &self.profile;
        let user: i32 = profile.try_get("id")?;
        let realm: i32 = profile.try_get("realm_id")?;
        let queue = activity
            .notification_queue(realm, user)
            .await
            .ok_or("no sender queue")?;
        let recipient = group_recipient(&self.transaction, &[user])
            .await?
            .ok_or("missing DM recipient")?;
        let cached = DirectSend {
            sender: user,
            sender_realm: realm,
            realm,
            recipient,
            body: &self.body,
            client: client.0,
            client_name: client.1,
        }
        .insert(&self.transaction)
        .await?;
        let id = cached.id;
        let mut muted: Vec<i32> = profile.try_get("muted")?;
        if input
            .read
            .unwrap_or_else(|| default_read_by_sender(&client.1.to_lowercase(), false))
        {
            muted.push(user);
        }
        let read = muted.contains(&user);
        write_receipts(&self.transaction, id, &[user], &muted).await?;
        let bytes = serde_json::to_vec(&cached)?;
        let flags = if read { vec!["read"] } else { Vec::new() };
        let selected = |field: &str, value: bool| -> Result<Vec<i32>, Error> {
            Ok(if profile.try_get::<_, bool>(field)? == value {
                vec![user]
            } else {
                Vec::new()
            })
        };
        let host = self.origin.split_once("://").expect("validated origin").1;
        let mut event = json!({
            "message": id, "message_dict": cached.wide(profile, std::slice::from_ref(profile))?,
            "type": "message", "realm_host": host, "presence_idle_user_ids": [],
            "online_push_user_ids": selected("online", true)?,
            "dm_mention_push_disabled_user_ids": selected("push", false)?,
            "dm_mention_email_disabled_user_ids": selected("email_notify", false)?,
            "stream_push_user_ids": [], "stream_email_user_ids": [],
            "topic_wildcard_mention_user_ids": [], "stream_wildcard_mention_user_ids": [],
            "followed_topic_push_user_ids": [], "followed_topic_email_user_ids": [],
            "topic_wildcard_mention_in_followed_topic_user_ids": [],
            "stream_wildcard_mention_in_followed_topic_user_ids": [],
            "muted_sender_user_ids": set_order(&muted).collect::<Vec<_>>(),
            "all_bot_user_ids": [], "push_device_registered_user_ids": selected("device", true)?,
            "disable_external_notifications": false,
        });
        for (field, value) in [
            ("local_id", input.local_id.as_deref()),
            ("sender_queue_id", input.queue_id.as_deref()),
        ] {
            if let Some(value) = value {
                event[field] = Value::String(value.to_owned());
            }
        }
        cache.warm(id, bytes).await;
        self.transaction.commit().await?;
        activity
            .publish(
                queue,
                json!({
                    "event": event,
                    "users": [{"id": user, "flags": flags, "mentioned_user_group_id": null}],
                }),
            )
            .await?;
        Ok((id, format!("{}/#narrow/dm/{user}/near/{id}", self.origin)))
    }
}
