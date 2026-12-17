use std::{collections::BTreeMap, net::SocketAddr};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio_postgres::{Error, Row, Transaction};

use super::{
    ScheduledWriteConfig,
    activity::ActivityPublisher,
    channel_send,
    dm_recipient::{find_group_recipient, group_recipient},
    form::Form,
    message_alert_words,
    message_render::Snapshot,
    persisted_send::{MessageWrite, write_receipts},
    scheduled_body::Body,
    scheduled_permissions::{self, Decision, DirectPolicy},
    scheduled_recipients::set_order,
};
use crate::{
    client_defaults::default_read_by_sender, draft_text::normalize_body, memcached,
    url_fragments::encode_user_ids,
};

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
    pub(super) offline_threshold_secs: Option<i32>,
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
        if self
            .offline_threshold_secs
            .is_some_and(|threshold| threshold <= 0)
        {
            return Err("Invalid offline threshold for sending messages");
        }
        Ok(())
    }

    pub(super) async fn invalidate(&self, id: i32) -> std::io::Result<()> {
        let address = self.address;
        let key = format!("{}message_dict:{id}", self.prefix);
        tokio::task::spawn_blocking(move || memcached::delete_keys(address, &[key])).await?
    }

    pub(super) async fn warm(&self, id: i32, bytes: Vec<u8>) {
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

pub(super) enum DirectMode {
    User,
    Welcome,
    Report(Body),
    Onboarding(Body, Box<super::user_create::CreatedEffects>),
}

enum Target {
    Direct(Vec<i32>),
    DirectEmails(Vec<String>),
    Channel(channel_send::Target),
}

pub(super) struct Input {
    content: String,
    target: Target,
    read: Option<bool>,
    local_id: Option<String>,
    queue_id: Option<String>,
}

impl Input {
    pub fn from_form(form: &Form, limit: usize) -> Option<Self> {
        if ["method", "sender", "forged", "time", "widget_content"]
            .iter()
            .any(|field| form.value(field).is_some())
        {
            return None;
        }
        let target = match form.value("type")? {
            "direct" | "private" => {
                if form.value("topic").is_some() || form.value("subject").is_some() {
                    return None;
                }
                parse_direct(form.value("to")?)?
            }
            "channel" | "stream" => Target::Channel(channel_send::Target::from_form(form)?),
            _ => return None,
        };
        let read = form.json_bool("read_by_sender").ok()?;
        let content = normalize_body(form.value("content")?, limit).ok()?;
        if content.contains(['@', '\x02', '\x03']) {
            return None;
        }
        Some(Self {
            content: content.into_owned(),
            target,
            read,
            local_id: form.value("local_id").map(str::to_owned),
            queue_id: form.value("queue_id").map(str::to_owned),
        })
    }

    pub(super) fn internal_direct(content: String, recipient: i32) -> Self {
        Self {
            content,
            target: Target::Direct(vec![recipient]),
            read: Some(false),
            local_id: None,
            queue_id: None,
        }
    }

    pub async fn prepare<'tx>(
        &self,
        transaction: Transaction<'tx>,
        config: &ScheduledWriteConfig,
        sender: i32,
        realm: i32,
    ) -> Result<Option<Prepared<'tx>>, Error> {
        let outcome = match &self.target {
            Target::Direct(recipients) => self
                .prepare_direct(
                    transaction,
                    config,
                    sender,
                    realm,
                    recipients,
                    DirectMode::User,
                )
                .await?
                .map(Prepared::Direct),
            Target::DirectEmails(emails) => {
                let Some(ids) = direct_email_ids(&transaction, config, realm, emails).await? else {
                    return Ok(None);
                };
                self.prepare_direct(transaction, config, sender, realm, &ids, DirectMode::User)
                    .await?
                    .map(Prepared::Direct)
            }
            Target::Channel(target) => target
                .prepare(transaction, config, sender, realm, &self.content)
                .await?
                .map(Prepared::Channel),
        };
        Ok(outcome)
    }

    pub fn fields(&self) -> &'static [&'static str] {
        match &self.target {
            Target::Direct(_) | Target::DirectEmails(_) => FIELDS,
            Target::Channel(target) => target.fields(),
        }
    }

    pub fn read_by_sender(&self, client: &str) -> bool {
        self.read
            .unwrap_or_else(|| default_read_by_sender(&client.to_lowercase(), false))
    }

    pub fn add_local_fields(&self, event: &mut Value) {
        for (field, value) in [
            ("local_id", self.local_id.as_deref()),
            ("sender_queue_id", self.queue_id.as_deref()),
        ] {
            if let Some(value) = value {
                event[field] = Value::String(value.to_owned());
            }
        }
    }

    pub(super) async fn prepare_direct<'tx>(
        &self,
        transaction: Transaction<'tx>,
        config: &ScheduledWriteConfig,
        sender: i32,
        realm: i32,
        recipients: &[i32],
        mode: DirectMode,
    ) -> Result<Option<PreparedDirect<'tx>>, Error> {
        let internal = !matches!(mode, DirectMode::User);
        let disable_external_notifications =
            matches!(mode, DirectMode::Welcome | DirectMode::Onboarding(..));
        if recipients.is_empty() {
            return Ok(None);
        }
        let mut members = recipients.to_vec();
        members.push(sender);
        members.sort_unstable();
        members.dedup();
        let cache = config
            .send_cache
            .as_ref()
            .expect("message sends configured");
        if !disable_external_notifications
            && members.len() > 1
            && cache.offline_threshold_secs.is_none()
        {
            return Ok(None);
        }
        let Some(origin) = config.realm_urls.get(&realm) else {
            return Ok(None);
        };
        let profiles = transaction
            .query(
                "SELECT u.id, u.email, u.full_name, u.delivery_email, u.realm_id, r.string_id,
                        u.avatar_source, u.avatar_version, u.email_address_visibility,
                        u.is_mirror_dummy,
                        u.enable_online_push_notifications AS online,
                        u.enable_offline_email_notifications AS email_notify,
                        u.enable_offline_push_notifications AS push,
                        (EXISTS (SELECT 1 FROM zulip.zerver_device WHERE user_id = u.id AND push_token_id IS NOT NULL)
                         OR EXISTS (SELECT 1 FROM zulip.zerver_pushdevicetoken WHERE user_id = u.id)) AS device,
                        CASE WHEN u.id = $3 THEN
                            ARRAY(SELECT user_profile_id FROM zulip.zerver_muteduser WHERE muted_user_id = u.id)
                        END AS muted
                 FROM zulip.zerver_userprofile u JOIN zulip.zerver_realm r ON r.id = u.realm_id
                 WHERE u.id = ANY($1::integer[]) AND u.is_active AND NOT r.deactivated
                   AND NOT u.is_mirror_dummy AND u.role <> 600
                   AND ((r.id = $2 AND NOT u.is_bot) OR ($4::boolean AND u.id = $3 AND u.is_bot))
                 ORDER BY u.id",
                &[&members, &realm, &sender, &internal],
            )
            .await?;
        if profiles.len() != members.len() {
            return Ok(None);
        }
        if !internal && members.len() > 1 {
            let result = scheduled_permissions::check(
                &transaction,
                sender,
                realm,
                &members,
                Some(recipients),
                None,
                false,
            )
            .await?;
            match result {
                Decision::Checked(DirectPolicy::Allowed) => {}
                Decision::Checked(policy @ DirectPolicy::RequiresHistory) => {
                    let Some(recipient) = find_group_recipient(&transaction, &members).await?
                    else {
                        return Ok(None);
                    };
                    if policy
                        .rejection(&transaction, realm, recipient)
                        .await?
                        .is_some()
                    {
                        return Ok(None);
                    }
                }
                _ => return Ok(None),
            }
        }
        let (body, effects) = match mode {
            DirectMode::Report(body) => (body, None),
            DirectMode::Onboarding(body, effects) => (body, Some(effects)),
            _ => {
                let Some(body) =
                    render_body(&transaction, config, realm, sender, &self.content, origin).await?
                else {
                    return Ok(None);
                };
                (body, None)
            }
        };
        let Some(alerts) =
            message_alert_words::matching_recipients(&transaction, &members, &self.content).await?
        else {
            return Ok(None);
        };
        Ok(Some(PreparedDirect {
            alerts,
            realm,
            internal,
            disable_external_notifications,
            effects,
            transaction,
            origin: origin.clone(),
            body,
            sender_index: members.binary_search(&sender).expect("sender in DM"),
            members,
            profiles,
        }))
    }
}

fn parse_direct(value: &str) -> Option<Target> {
    if let Ok(ids) = serde_json::from_str::<Vec<i32>>(value) {
        return Some(Target::Direct(ids));
    }
    let decoded =
        serde_json::from_str::<Value>(value).unwrap_or_else(|_| Value::String(value.to_owned()));
    let candidates: Vec<&str> = match &decoded {
        Value::String(text) => text.split(',').collect(),
        Value::Array(values) => values.iter().map(Value::as_str).collect::<Option<_>>()?,
        _ => return None,
    };
    let mut emails: Vec<String> = candidates
        .into_iter()
        .map(|email| email.trim_matches(crate::draft_text::is_python_whitespace))
        .filter(|email| !email.is_empty())
        .map(str::to_owned)
        .collect();
    if emails.is_empty() || emails.iter().any(|email| email.contains('\0')) {
        return None;
    }
    emails.sort_unstable();
    emails.dedup();
    Some(Target::DirectEmails(emails))
}

async fn direct_email_ids(
    tx: &Transaction<'_>,
    config: &ScheduledWriteConfig,
    realm: i32,
    emails: &[String],
) -> Result<Option<Vec<i32>>, Error> {
    let Some(bots) = config.cross_realm_bot_emails.as_deref() else {
        return Ok(None);
    };
    if emails
        .iter()
        .any(|email| crate::draft_recipients::is_cross_realm_bot(email, bots))
    {
        return Ok(None);
    }
    // API recipients use the public address. The delivery address may be private.
    let rows = tx.query(
        "SELECT u.id FROM unnest($1::text[]) WITH ORDINALITY AS supplied(email, position)
         JOIN zulip.zerver_userprofile AS u ON u.realm_id=$2 AND upper(u.email::text) = upper(supplied.email)
         ORDER BY supplied.position",
        &[&emails, &realm],
    ).await?;
    if rows.len() != emails.len() {
        return Ok(None);
    }
    rows.iter()
        .map(|row| row.try_get(0))
        .collect::<Result<_, Error>>()
        .map(Some)
}

pub(super) async fn render_body(
    tx: &Transaction<'_>,
    config: &ScheduledWriteConfig,
    realm: i32,
    sender: i32,
    content: &str,
    origin: &str,
) -> Result<Option<Body>, Error> {
    let Some(snapshot) = Snapshot::load(tx, config, realm, sender, content).await? else {
        return Ok(None);
    };
    let rules = snapshot.rules()?;
    Ok(snapshot
        .render(content.to_owned(), Some(origin), &rules)
        .filter(|body| {
            body.uploads.is_empty() && !body.html.contains("<img ") && !body.html.contains("<a ")
        }))
}

#[derive(Serialize)]
pub(super) struct Sent {
    pub id: i32,
    pub message_url: String,
    pub message_link: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub automatic_new_visibility_policy: Option<i16>,
}

pub(super) enum Prepared<'a> {
    Direct(PreparedDirect<'a>),
    Channel(channel_send::Prepared<'a>),
}

impl Prepared<'_> {
    pub async fn send(
        self,
        input: &Input,
        client: (i32, &str),
        cache: &MessageSendCache,
        activity: &ActivityPublisher,
    ) -> Result<Sent, Box<dyn std::error::Error + Send + Sync>> {
        match self {
            Self::Direct(prepared) => {
                let (id, url) = prepared.send(input, client, cache, activity).await?;
                Ok(Sent {
                    id,
                    message_url: url.clone(),
                    message_link: url,
                    automatic_new_visibility_policy: None,
                })
            }
            Self::Channel(prepared) => prepared.send(input, client, cache, activity).await,
        }
    }
}

pub(super) struct PreparedDirect<'a> {
    realm: i32,
    internal: bool,
    disable_external_notifications: bool,
    effects: Option<Box<super::user_create::CreatedEffects>>,
    alerts: Vec<i32>,
    transaction: Transaction<'a>,
    origin: String,
    body: Body,
    members: Vec<i32>,
    profiles: Vec<Row>,
    sender_index: usize,
}

impl PreparedDirect<'_> {
    pub(super) async fn send(
        self,
        input: &Input,
        client: (i32, &str),
        cache: &MessageSendCache,
        activity: &ActivityPublisher,
    ) -> Result<(i32, String), Box<dyn std::error::Error + Send + Sync>> {
        let profile = &self.profiles[self.sender_index];
        let user = self.members[self.sender_index];
        let realm = self.realm;
        // Django sends to the sender first to reduce the latency of the local echo.
        let others: Vec<_> = self
            .members
            .iter()
            .copied()
            .filter(|id| *id != user)
            .collect();
        let ordered: Vec<_> = std::iter::once(user).chain(set_order(&others)).collect();
        let queues = activity
            .notification_queues(realm, &ordered)
            .await
            .ok_or("no message recipient queues")?;
        let account_queues = match self.effects.as_deref() {
            Some(effects) => Some(
                activity
                    .notification_queues(realm, &effects.recipients)
                    .await
                    .ok_or("no account creation queues")?,
            ),
            None => None,
        };
        let recipient = group_recipient(&self.transaction, &self.members)
            .await?
            .ok_or("missing DM recipient")?;
        let cached = MessageWrite {
            sender: user,
            sender_realm: profile.try_get("realm_id")?,
            realm,
            recipient,
            body: &self.body,
            client: client.0,
            client_name: client.1,
        }
        .direct(&self.transaction)
        .await?;
        let id = cached.id;
        let mut muted: Vec<i32> = profile.try_get("muted")?;
        if input.read_by_sender(client.1) {
            muted.push(user);
        }
        write_receipts(
            &self.transaction,
            id,
            &self.members,
            &muted,
            &self.alerts,
            true,
        )
        .await?;
        if let Some(effects) = self.effects.as_deref() {
            self.transaction
                .execute(
                    "UPDATE zulip.zerver_usermessage SET flags=flags | 2
                 WHERE message_id=$1 AND user_profile_id=$2",
                    &[&id, &effects.target],
                )
                .await?;
        }
        let bytes = serde_json::to_vec(&cached)?;
        let selected = |field: &str, value: bool| -> Result<Vec<i32>, Error> {
            let mut selected = Vec::new();
            for (&member, profile) in self.members.iter().zip(&self.profiles) {
                if profile.try_get::<_, bool>(field)? == value {
                    selected.push(member);
                }
            }
            Ok(set_order(&selected).collect())
        };
        let idle = if self.disable_external_notifications {
            Vec::new()
        } else {
            self.idle_recipients(user, &muted, cache.offline_threshold_secs)
                .await?
        };
        let host = self.origin.split_once("://").expect("validated origin").1;
        let mut event = json!({
            "message": id, "message_dict": cached.wide_direct(profile, &self.profiles)?,
            "type": "message", "realm_host": host, "presence_idle_user_ids": idle,
            "online_push_user_ids": selected("online", true)?,
            "dm_mention_push_disabled_user_ids": selected("push", false)?,
            "dm_mention_email_disabled_user_ids": selected("email_notify", false)?,
            "stream_push_user_ids": [], "stream_email_user_ids": [],
            "topic_wildcard_mention_user_ids": [], "stream_wildcard_mention_user_ids": [],
            "followed_topic_push_user_ids": [], "followed_topic_email_user_ids": [],
            "topic_wildcard_mention_in_followed_topic_user_ids": [],
            "stream_wildcard_mention_in_followed_topic_user_ids": [],
            "muted_sender_user_ids": set_order(&muted).collect::<Vec<_>>(),
            "all_bot_user_ids": if self.internal {vec![user]} else {vec![]},
            "push_device_registered_user_ids": selected("device", true)?,
            "disable_external_notifications": self.disable_external_notifications,
        });
        input.add_local_fields(&mut event);
        cache.warm(id, bytes).await;
        self.transaction.commit().await?;
        if let (Some(effects), Some(queues)) = (self.effects, account_queues) {
            effects.cache.invalidate(&effects.cache_manifest).await?;
            for event in effects.events {
                activity.notify_queues(queues.clone(), event).await?;
            }
            activity
                .publish(super::user_create::QUEUE, effects.email)
                .await?;
        }
        publish(activity, queues, event, &muted, &self.alerts).await?;
        let slug = encode_user_ids(self.members.into_iter().map(i64::from).collect(), true);
        Ok((id, format!("{}/#narrow/{slug}/near/{id}", self.origin)))
    }

    async fn idle_recipients(
        &self,
        sender: i32,
        muted: &[i32],
        threshold: Option<i32>,
    ) -> Result<Vec<i32>, Error> {
        let Some(threshold) = threshold else {
            return Ok(Vec::new());
        };
        let mut eligible = Vec::new();
        for (&member, profile) in self.members.iter().zip(&self.profiles) {
            if member != sender
                && !muted.contains(&member)
                && (profile.try_get::<_, bool>("email_notify")?
                    || (profile.try_get::<_, bool>("push")?
                        && profile.try_get::<_, bool>("device")?))
            {
                eligible.push(member);
            }
        }
        presence_idle(&self.transaction, &eligible, threshold).await
    }
}

pub(super) async fn publish(
    activity: &ActivityPublisher,
    queues: BTreeMap<&str, Vec<i32>>,
    event: Value,
    muted: &[i32],
    alerts: &[i32],
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    for (queue, recipients) in queues {
        let users = recipients
            .into_iter()
            .map(|id| {
                let flags = [
                    (muted.contains(&id), "read"),
                    (alerts.contains(&id), "has_alert_word"),
                ]
                .into_iter()
                .filter_map(|(present, label)| present.then_some(label))
                .collect::<Vec<_>>();
                json!({"id": id, "flags": flags, "mentioned_user_group_id": null})
            })
            .collect::<Vec<_>>();
        activity
            .publish(queue, json!({"event": event, "users": users}))
            .await?;
    }
    Ok(())
}

pub(super) async fn presence_idle(
    tx: &Transaction<'_>,
    eligible: &[i32],
    threshold: i32,
) -> Result<Vec<i32>, Error> {
    if eligible.is_empty() {
        return Ok(Vec::new());
    }
    tx.query(
        "SELECT uid FROM unnest($1::integer[]) uid WHERE NOT EXISTS (
                 SELECT 1 FROM zulip.zerver_userpresence p WHERE p.user_profile_id = uid
                 AND p.last_active_time >= statement_timestamp() - $2::integer * interval '1 second'
             ) ORDER BY uid",
        &[&eligible, &threshold],
    )
    .await?
    .iter()
    .map(|row| row.try_get(0))
    .collect()
}
