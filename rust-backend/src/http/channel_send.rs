use std::collections::BTreeMap;

use serde_json::{Value, json};
use tokio_postgres::{Error, Row, Transaction};

use super::{
    ScheduledWriteConfig,
    activity::ActivityPublisher,
    attachments, channel_metadata,
    form::Form,
    message_alert_words,
    message_send::{
        AttachmentUse, Input, MentionReceipts, MessageSendCache, PreparedBody, Sent,
        prepare_send_body,
    },
    native_inbound_email::uploads::{self, Uploads},
    persisted_send::{MessageWrite, write_receipts},
    read_message::topic_links,
    scheduled_body::Body,
    scheduled_mentions,
    scheduled_permissions::{self, Decision},
    scheduled_previews::Thumbnail,
    scheduled_recipients::set_order,
    user_topics::{self, TopicUpdate},
};
use crate::{
    draft_text::normalize_topic,
    markdown_topic_links::Payload,
    message_topic::normalize_channel_topic,
    reminder_context::append_topic_link_label,
    url_fragments::{encode_channel, encode_hash_component},
};

const EMPTY_TOPIC_NAME: &str = "general chat";
const FIELDS_TOPIC: &[&str] = &[
    "client",
    "type",
    "to",
    "content",
    "widget_content",
    "read_by_sender",
    "local_id",
    "queue_id",
    "topic",
];
const FIELDS_SUBJECT: &[&str] = &[
    "client",
    "type",
    "to",
    "content",
    "widget_content",
    "read_by_sender",
    "local_id",
    "queue_id",
    "subject",
];

type SendError = Box<dyn std::error::Error + Send + Sync>;

enum Address {
    Id(i64),
    Name(String),
}

enum Content<'a> {
    Message(&'a Input),
    Report(PreparedBody),
    WebhookReply(Body),
}

pub(super) struct Target {
    address: Address,
    topic: String,
    legacy_subject: bool,
}

impl Target {
    pub(super) fn for_stream_id(stream: i64, topic: String) -> Self {
        Self {
            address: Address::Id(stream),
            topic,
            legacy_subject: false,
        }
    }

    pub(super) fn scheduled(stream: i64, topic: &str) -> Option<Self> {
        let normalized = normalize_channel_topic(topic, EMPTY_TOPIC_NAME).ok()?;
        (normalize_topic(normalized, 60)? == topic)
            .then(|| Self::for_stream_id(stream, topic.to_owned()))
    }

    pub(super) async fn prepare_report<'tx>(
        &self,
        tx: Transaction<'tx>,
        config: &ScheduledWriteConfig,
        sender: i32,
        realm: i32,
        body: Body,
    ) -> Result<Option<Prepared<'tx>>, Error> {
        self.prepare_inner(
            tx,
            config,
            sender,
            realm,
            Content::Report(PreparedBody::without_attachments(body)),
        )
        .await
    }

    pub(super) async fn prepare_gateway_email<'tx>(
        &self,
        tx: Transaction<'tx>,
        config: &ScheduledWriteConfig,
        sender: i32,
        realm: i32,
        rendered: PreparedBody,
    ) -> Result<Option<Prepared<'tx>>, Error> {
        self.prepare_inner(tx, config, sender, realm, Content::Report(rendered))
            .await
    }

    pub(super) async fn prepare_webhook_reply<'tx>(
        &self,
        tx: Transaction<'tx>,
        config: &ScheduledWriteConfig,
        sender: i32,
        realm: i32,
        body: Body,
    ) -> Result<Option<Prepared<'tx>>, Error> {
        self.prepare_inner(tx, config, sender, realm, Content::WebhookReply(body))
            .await
    }

    pub fn from_form(form: &Form) -> Option<Self> {
        let raw_address = form.value("to")?;
        let address = serde_json::from_str::<Value>(raw_address)
            .unwrap_or_else(|_| Value::String(raw_address.to_owned()));
        let value = match &address {
            Value::Array(items) => {
                let [item] = items.as_slice() else {
                    return None;
                };
                item
            }
            value => value,
        };
        let address = if let Some(name) = value.as_str() {
            let name = name.trim_matches(crate::draft_text::is_python_whitespace);
            if name.is_empty() || name.contains('\0') {
                return None;
            }
            Address::Name(name.to_owned())
        } else {
            Address::Id(value.as_i64()?)
        };
        let (raw, legacy_subject) = match (form.value("topic"), form.value("subject")) {
            (Some(topic), None) => (topic, false),
            (None, Some(topic)) => (topic, true),
            _ => return None,
        };
        let normalized = normalize_channel_topic(raw, EMPTY_TOPIC_NAME).ok()?;
        let topic = normalize_topic(normalized, 60)?.into_owned();
        Some(Self {
            address,
            topic,
            legacy_subject,
        })
    }

    pub fn fields(&self) -> &'static [&'static str] {
        if self.legacy_subject {
            FIELDS_SUBJECT
        } else {
            FIELDS_TOPIC
        }
    }

    pub async fn prepare<'tx>(
        &self,
        tx: Transaction<'tx>,
        config: &ScheduledWriteConfig,
        sender: i32,
        realm: i32,
        input: &Input,
    ) -> Result<Option<Prepared<'tx>>, Error> {
        self.prepare_inner(tx, config, sender, realm, Content::Message(input))
            .await
    }

    async fn prepare_inner<'tx>(
        &self,
        tx: Transaction<'tx>,
        config: &ScheduledWriteConfig,
        sender: i32,
        realm: i32,
        content: Content<'_>,
    ) -> Result<Option<Prepared<'tx>>, Error> {
        let internal = matches!(content, Content::Report(_));
        let webhook_reply = matches!(content, Content::WebhookReply(_));
        let Some(origin) = config.realm_urls.get(&realm) else {
            return Ok(None);
        };
        let Some(threshold) = config
            .send_cache
            .as_ref()
            .and_then(|cache| cache.offline_threshold_secs)
        else {
            return Ok(None);
        };
        let stream = match &self.address {
            Address::Id(id) => *id,
            Address::Name(name) => {
                let Some(row) = tx
                    .query_opt(
                        "SELECT id FROM zulip.zerver_stream
                     WHERE realm_id=$1 AND upper(name::text) = upper($2::text) AND NOT deactivated",
                        &[&realm, name],
                    )
                    .await?
                else {
                    return Ok(None);
                };
                row.try_get(0)?
            }
        };
        let Some(channel) = tx.query_opt(
            "SELECT name, invite_only, is_web_public, history_public_to_subscribers, recipient_id,
                    can_administer_channel_group_id, can_add_subscribers_group_id, can_subscribe_group_id
             FROM zulip.zerver_stream WHERE id = $1 AND realm_id = $2 AND NOT deactivated",
            &[&stream, &realm],
        ).await? else {
            return Ok(None);
        };
        let recipient: Option<i32> = channel.try_get("recipient_id")?;
        let Some(recipient) = recipient else {
            return Ok(None);
        };
        let public = !channel.try_get::<_, bool>("invite_only")?;
        let web_public = channel.try_get::<_, bool>("is_web_public")?;
        let include_unsubscribed_sender = internal || webhook_reply;
        let profiles = tx.query(
            "SELECT u.id, u.email, u.full_name, u.delivery_email, u.realm_id, r.string_id,
                    u.avatar_source, u.avatar_version, u.email_address_visibility,
                    u.is_mirror_dummy, u.is_bot, u.bot_type, u.is_active, u.role,
                    u.enable_online_push_notifications AS online,
                    u.enable_offline_email_notifications AS email_notify,
                    u.enable_offline_push_notifications AS push,
                    u.automatically_follow_topics_policy AS auto_follow,
                    u.automatically_unmute_topics_in_muted_streams_policy AS auto_unmute,
                    (EXISTS (SELECT 1 FROM zulip.zerver_device WHERE user_id = u.id AND push_token_id IS NOT NULL)
                     OR EXISTS (SELECT 1 FROM zulip.zerver_pushdevicetoken WHERE user_id = u.id)) AS device,
                    CASE WHEN u.id = $1 THEN
                        ARRAY(SELECT user_profile_id FROM zulip.zerver_muteduser WHERE muted_user_id = u.id)
                    END AS muted,
                    sub.id IS NOT NULL AS subscribed,
                    COALESCE(sub.is_muted, false) AS is_muted,
                    COALESCE(t.visibility_policy, 0::smallint) AS visibility,
                    COALESCE(sub.push_notifications, u.enable_stream_push_notifications) AS channel_push,
                    COALESCE(sub.email_notifications, u.enable_stream_email_notifications) AS channel_email,
                    u.enable_followed_topic_push_notifications AS followed_push,
                    u.enable_followed_topic_email_notifications AS followed_email,
                    sub.wildcard_mentions_notify AS channel_wildcards,
                    u.wildcard_mentions_notify AS global_wildcards,
                    u.enable_followed_topic_wildcard_mentions_notify AS followed_wildcards
             FROM zulip.zerver_userprofile u
             JOIN zulip.zerver_realm r ON r.id = u.realm_id
             LEFT JOIN zulip.zerver_subscription sub ON sub.user_profile_id = u.id
               AND sub.recipient_id = $2 AND sub.active AND sub.is_user_active
             LEFT JOIN zulip.zerver_usertopic t ON t.user_profile_id = u.id AND t.stream_id = $3
               AND upper(t.topic_name) = upper($4::text)
             WHERE sub.id IS NOT NULL OR (u.id = $1 AND ($5::boolean OR (u.is_bot AND u.bot_type = 1)))
             ORDER BY u.id",
            &[&sender, &recipient, &stream, &self.topic, &include_unsubscribed_sender],
        ).await?;
        let allowed_bot = |kind: Option<i16>| {
            kind == Some(1)
                || ((config.native_outgoing_webhooks || webhook_reply) && kind == Some(3))
                || ((config.native_embedded_bots || webhook_reply) && kind == Some(4))
        };
        let mut members = Vec::with_capacity(profiles.len());
        let mut sender_index = None;
        for (index, profile) in profiles.iter().enumerate() {
            let id: i32 = profile.try_get("id")?;
            if id == sender {
                sender_index = Some(index);
                if internal {
                    if profile.try_get::<_, bool>("subscribed")?
                        || !profile.try_get::<_, bool>("is_bot")?
                        || !profile.try_get::<_, bool>("is_active")?
                    {
                        return Ok(None);
                    }
                    continue;
                }
            }
            if profile.try_get::<_, i32>("realm_id")? != realm
                || !profile.try_get::<_, bool>("is_active")?
                || (profile.try_get::<_, bool>("is_bot")?
                    && !allowed_bot(profile.try_get("bot_type")?))
                || profile.try_get::<_, bool>("is_mirror_dummy")?
            {
                return Ok(None);
            }
            if profile.try_get::<_, bool>("subscribed")? {
                members.push(id);
            }
        }
        let Some(sender_index) = sender_index else {
            return Ok(None);
        };
        let profile = &profiles[sender_index];
        if webhook_reply
            && (!(public || web_public || profile.try_get::<_, bool>("subscribed")?)
                || !profile.try_get::<_, bool>("is_bot")?
                || !matches!(profile.try_get::<_, Option<i16>>("bot_type")?, Some(3 | 4)))
        {
            return Ok(None);
        }
        let mut alert = None;
        if !internal
            && (profile.try_get::<_, i16>("role")? == 600
                || !matches!(
                    scheduled_permissions::channel(
                        &tx,
                        sender,
                        realm,
                        stream,
                        &self.topic,
                        webhook_reply,
                        &mut alert
                    )
                    .await?,
                    Decision::Checked(_)
                )
                || alert.is_some())
        {
            return Ok(None);
        }
        let shared_history =
            public || web_public || channel.try_get::<_, bool>("history_public_to_subscribers")?;
        let named_link = if internal
            || public
            || web_public
            || profile.try_get::<_, bool>("subscribed")?
            || matches!(profile.try_get::<_, i16>("role")?, 100 | 200)
        {
            true
        } else {
            let groups = scheduled_permissions::channel_groups(&tx, sender).await?;
            let metadata_groups = [
                channel.try_get("can_administer_channel_group_id")?,
                channel.try_get("can_add_subscribers_group_id")?,
                channel.try_get("can_subscribe_group_id")?,
            ];
            metadata_groups.iter().any(|id| groups.contains(id))
        };
        let (rendered, automatic_visibility) = match content {
            Content::Report(rendered) => (rendered, None),
            Content::WebhookReply(body) => (PreparedBody::without_attachments(body), None),
            Content::Message(input) => {
                let visibility = if profile.try_get::<_, bool>("is_bot")? {
                    None
                } else {
                    automatic_topic_visibility(
                        &tx,
                        profile,
                        recipient,
                        realm,
                        &self.topic,
                        shared_history,
                    )
                    .await?
                };
                let Some(rendered) = prepare_send_body(
                    &tx,
                    config,
                    realm,
                    sender,
                    &input.content,
                    origin,
                    if web_public {
                        AttachmentUse::Disabled
                    } else {
                        input.attachment_use
                    },
                )
                .await?
                else {
                    return Ok(None);
                };
                (rendered, visibility)
            }
        };
        let wildcards = if internal || webhook_reply {
            Default::default()
        } else {
            rendered.body.wildcards()
        };
        if scheduled_permissions::check_wildcards(
            &tx,
            sender,
            realm,
            recipient,
            &self.topic,
            wildcards,
        )
        .await?
        .is_some()
        {
            return Ok(None);
        }
        let topic_participants = if wildcards.topic {
            scheduled_permissions::topic_participants(&tx, realm, recipient, &self.topic, sender)
                .await?
        } else {
            Vec::new()
        };
        if !internal && !webhook_reply && rendered.body.denied_group().is_some() {
            return Ok(None);
        }
        let individual_mentions = rendered.body.individual_mentions();
        let mut mentioned: Vec<i32> = if internal || webhook_reply {
            Vec::new()
        } else {
            individual_mentions
                .iter()
                .copied()
                .filter(|id| members.binary_search(id).is_ok())
                .collect()
        };
        let mut outgoing_webhooks = Vec::new();
        if (config.native_outgoing_webhooks || config.native_embedded_bots)
            && !internal
            && !webhook_reply
            && rendered.body.content.contains('@')
        {
            let mentions = individual_mentions;
            if !mentions.is_empty() {
                if profiles[sender_index].try_get::<_, bool>("is_bot")? {
                    return Ok(None);
                }
                let candidates = mentions.iter().copied().collect::<Vec<_>>();
                outgoing_webhooks = tx
                    .query(
                        "SELECT bot.id FROM zulip.zerver_userprofile bot
                     WHERE bot.id=ANY($1) AND bot.realm_id=$2 AND bot.is_active AND bot.is_bot
                       AND ((bot.bot_type=3 AND $5) OR (bot.bot_type=4 AND $6 AND EXISTS (
                           SELECT FROM zulip.zerver_service service
                           WHERE service.user_profile_id=bot.id AND service.name IN ('helloworld','followup','virtual_fs','giphy')
                       )))
                       AND NOT bot.is_mirror_dummy AND NOT bot.is_deleted AND bot.role<>600
                       AND ($3 OR bot.id=ANY($4))
                     ORDER BY bot.id",
                        &[
                            &candidates,
                            &realm,
                            &(public || web_public),
                            &members,
                            &config.native_outgoing_webhooks,
                            &config.native_embedded_bots,
                        ],
                    )
                    .await?
                    .iter()
                    .map(|row| row.try_get(0))
                    .collect::<Result<_, Error>>()?;
                if mentions.iter().any(|id| {
                    mentioned.binary_search(id).is_err() && !outgoing_webhooks.contains(id)
                }) {
                    return Ok(None);
                }
            }
        }
        let mentioned_groups = if internal || webhook_reply {
            BTreeMap::new()
        } else {
            scheduled_mentions::group_recipients(
                &tx,
                realm,
                rendered.body.group_mentions(),
                &members,
                individual_mentions,
            )
            .await?
        };
        mentioned.extend(mentioned_groups.keys().copied());
        mentioned.sort_unstable();
        let filters = tx.query(
            r#"SELECT pattern, url_template FROM zulip.zerver_realmfilter WHERE realm_id=$1 ORDER BY "order""#,
            &[&realm],
        ).await?.iter().map(|row| Ok((row.try_get(0)?, row.try_get(1)?))).collect::<Result<Vec<_>, Error>>()?;
        let Some(links) = topic_links(&self.topic, &filters) else {
            return Ok(None);
        };
        let Some(alerts) = message_alert_words::matching_recipients(
            &tx,
            &members,
            &rendered.body.content,
            config.alert_word_lowercase.as_deref(),
        )
        .await?
        else {
            return Ok(None);
        };
        Ok(Some(Prepared {
            alerts,
            tx,
            sender_index,
            members,
            profiles,
            body: rendered.body,
            attachments: rendered.attachments,
            thumbnails: rendered.thumbnails,
            origin: origin.clone(),
            channel_name: channel.try_get("name")?,
            named_link,
            public,
            web_public,
            realm,
            stream,
            recipient,
            topic: self.topic.clone(),
            links,
            threshold,
            automatic_visibility,
            mentioned,
            mentioned_groups,
            channel_wildcard: wildcards.channel,
            topic_participants,
            outgoing_webhooks,
            scheduled_job: None,
        }))
    }
}

async fn automatic_topic_visibility(
    tx: &Transaction<'_>,
    sender: &Row,
    recipient: i32,
    realm: i32,
    topic: &str,
    shared_history: bool,
) -> Result<Option<i16>, Error> {
    let visibility: i16 = sender.try_get("visibility")?;
    if visibility == 3 {
        return Ok(None);
    }
    let follow: i16 = sender.try_get("auto_follow")?;
    let unmute: i16 = sender.try_get("auto_unmute")?;
    let muted: bool = sender.try_get("is_muted")?;
    if matches!(follow, 1 | 2) {
        return Ok(Some(3));
    }
    let unmute_on_send = (muted && visibility != 2 && matches!(unmute, 1 | 2)).then_some(2);
    if visibility != 0 || (follow != 3 && !(muted && unmute == 3)) {
        return Ok(unmute_on_send);
    }
    let sender_id: i32 = sender.try_get("id")?;
    let history: bool = tx
        .query_one(
            "SELECT EXISTS(SELECT 1 FROM zulip.zerver_message m
           WHERE m.recipient_id = $1 AND m.realm_id = $2 AND m.is_channel_message
             AND upper(m.subject) = upper($3::text)
             AND ($4 OR EXISTS (SELECT 1 FROM zulip.zerver_usermessage um
                  WHERE um.message_id = m.id AND um.user_profile_id = $5)))",
            &[&recipient, &realm, &topic, &shared_history, &sender_id],
        )
        .await?
        .try_get(0)?;
    if !history {
        if follow == 3 {
            return Ok(Some(3));
        }
        if muted && unmute == 3 {
            return Ok(Some(2));
        }
    }
    Ok(unmute_on_send)
}

pub(super) struct Prepared<'a> {
    alerts: Vec<i32>,
    tx: Transaction<'a>,
    sender_index: usize,
    members: Vec<i32>,
    profiles: Vec<Row>,
    body: Body,
    attachments: Vec<i64>,
    thumbnails: Vec<Thumbnail>,
    origin: String,
    channel_name: String,
    named_link: bool,
    public: bool,
    web_public: bool,
    realm: i32,
    stream: i64,
    recipient: i32,
    topic: String,
    links: Vec<Payload>,
    threshold: i32,
    automatic_visibility: Option<i16>,
    mentioned: Vec<i32>,
    mentioned_groups: BTreeMap<i32, i64>,
    channel_wildcard: bool,
    topic_participants: Vec<i32>,
    outgoing_webhooks: Vec<i32>,
    scheduled_job: Option<super::scheduled_delivery::Completion>,
}

impl Prepared<'_> {
    pub(super) fn for_scheduled_job(
        mut self,
        job: super::scheduled_delivery::Completion,
        recipient: i32,
        has_attachment: bool,
    ) -> Option<Self> {
        if self.recipient != recipient || (has_attachment && self.attachments.is_empty()) {
            return None;
        }
        self.scheduled_job = Some(job);
        Some(self)
    }

    pub async fn send(
        self,
        input: &Input,
        client: (i32, &str),
        cache: &MessageSendCache,
        activity: &ActivityPublisher,
    ) -> Result<Sent, SendError> {
        self.send_with_uploads(input, client, cache, activity, None)
            .await
    }

    pub(super) fn matches_email_uploads(&self, uploads: &Uploads) -> bool {
        uploads.matches(&self.attachments)
    }

    pub(super) async fn send_with_uploads(
        self,
        input: &Input,
        client: (i32, &str),
        cache: &MessageSendCache,
        activity: &ActivityPublisher,
        uploads: Option<Uploads>,
    ) -> Result<Sent, SendError> {
        let profile = &self.profiles[self.sender_index];
        let sender: i32 = profile.try_get("id")?;
        let others: Vec<_> = self
            .members
            .iter()
            .copied()
            .filter(|id| *id != sender)
            .collect();
        let ordered: Vec<_> = self
            .members
            .contains(&sender)
            .then_some(sender)
            .into_iter()
            .chain(set_order(&others))
            .collect();
        let queues = activity
            .notification_queues(self.realm, &ordered)
            .await
            .ok_or("no channel queues")?;
        let scheduled_removal =
            super::scheduled_delivery::Removal::prepare(self.scheduled_job, activity, self.realm)
                .await?;
        let cached = MessageWrite {
            sender,
            sender_realm: profile.try_get("realm_id")?,
            realm: self.realm,
            recipient: self.recipient,
            body: &self.body,
            has_attachment: !self.attachments.is_empty(),
            widget: input.widget.as_ref(),
            client: client.0,
            client_name: client.1,
        }
        .channel(&self.tx, &self.topic, self.links)
        .await?;
        let id = cached.id;
        let mut attachment_events = Vec::with_capacity(self.attachments.len());
        for attachment in self.attachments.iter().copied() {
            attachment_events.push(
                attachments::claim_file(&self.tx, attachment, id, self.realm, self.public).await?,
            );
        }
        let mut muted: Vec<i32> = profile.try_get("muted")?;
        if self.members.contains(&sender) && input.read_by_sender(client.1) {
            muted.push(sender);
        }
        // Persist receipts for idle subscribers so a concurrent return cannot miss this message.
        write_receipts(&self.tx, id, &self.members, &muted, &self.alerts, false).await?;
        if !self.mentioned.is_empty()
            || self.channel_wildcard
            || !self.topic_participants.is_empty()
        {
            self.tx
                .execute(
                    "UPDATE zulip.zerver_usermessage SET flags=flags | $3::integer
                          | (8 * (user_profile_id=ANY($2::integer[]))::integer)
                          | (32 * (user_profile_id=ANY($4::integer[]))::integer)
                     WHERE message_id=$1 AND ($3<>0 OR user_profile_id=ANY($2::integer[])
                                                 OR user_profile_id=ANY($4::integer[]))",
                    &[
                        &id,
                        &self.mentioned,
                        &(16 * i32::from(self.channel_wildcard)),
                        &self.topic_participants,
                    ],
                )
                .await?;
        }
        let activation_recipients = match self
            .tx
            .query_opt(
                "WITH previous AS MATERIALIZED (
                 SELECT id, is_recently_active FROM zulip.zerver_stream
                 WHERE id = $1 AND (first_message_id IS NULL OR NOT is_recently_active)
                 FOR NO KEY UPDATE
             )
             UPDATE zulip.zerver_stream AS s
             SET first_message_id = COALESCE(s.first_message_id, $2), is_recently_active = true
             FROM previous WHERE s.id = previous.id
             RETURNING NOT previous.is_recently_active AS reactivated,
                       s.invite_only, s.is_web_public, s.can_administer_channel_group_id,
                       s.can_subscribe_group_id, s.can_add_subscribers_group_id",
                &[&self.stream, &id],
            )
            .await?
        {
            Some(channel) if channel.try_get::<_, bool>("reactivated")? => {
                let permission_groups = [
                    channel.try_get("can_administer_channel_group_id")?,
                    channel.try_get("can_subscribe_group_id")?,
                    channel.try_get("can_add_subscribers_group_id")?,
                ];
                Some(
                    channel_metadata::recipients(
                        &self.tx,
                        self.realm,
                        Some(self.recipient),
                        channel.try_get("invite_only")?,
                        channel.try_get("is_web_public")?,
                        &permission_groups,
                    )
                    .await?,
                )
            }
            _ => None,
        };
        let mut eligible = Vec::new();
        let mut bots = Vec::new();
        let mut channel_push = Vec::new();
        let mut channel_email = Vec::new();
        let mut followed_push = Vec::new();
        let mut followed_email = Vec::new();
        let mut topic_wildcards = Vec::new();
        let mut channel_wildcards = Vec::new();
        let mut followed_topic_wildcards = Vec::new();
        let mut followed_channel_wildcards = Vec::new();
        let mut online = Vec::new();
        let mut push_disabled = Vec::new();
        let mut email_disabled = Vec::new();
        let mut devices = Vec::new();
        for profile in &self.profiles {
            if !profile.try_get::<_, bool>("subscribed")? {
                continue;
            }
            let member: i32 = profile.try_get("id")?;
            if profile.try_get::<_, bool>("is_bot")? {
                bots.push(member);
                continue;
            }
            let visibility: i16 = profile.try_get("visibility")?;
            let enabled =
                visibility != 1 && (!profile.try_get::<_, bool>("is_muted")? || visibility == 2);
            let stream_push = enabled && profile.try_get::<_, bool>("channel_push")?;
            let stream_email = enabled && profile.try_get::<_, bool>("channel_email")?;
            let topic_push = visibility == 3 && profile.try_get::<_, bool>("followed_push")?;
            let topic_email = visibility == 3 && profile.try_get::<_, bool>("followed_email")?;
            let mention = self.mentioned.binary_search(&member).is_ok();
            let topic_participant = self.topic_participants.binary_search(&member).is_ok();
            let (wildcard_enabled, followed_wildcard_enabled) =
                if self.channel_wildcard || topic_participant {
                    let override_enabled: Option<bool> = profile.try_get("channel_wildcards")?;
                    let wildcard_enabled = visibility != 1
                        && match override_enabled {
                            Some(enabled) => enabled,
                            None => enabled && profile.try_get::<_, bool>("global_wildcards")?,
                        };
                    (
                        wildcard_enabled,
                        visibility == 3 && profile.try_get::<_, bool>("followed_wildcards")?,
                    )
                } else {
                    (false, false)
                };
            let mention_enabled = mention || wildcard_enabled || followed_wildcard_enabled;
            let mention_email = mention_enabled && profile.try_get::<_, bool>("email_notify")?;
            let mention_push = mention_enabled && profile.try_get::<_, bool>("push")?;
            let device: bool = profile.try_get("device")?;
            for (enabled, users) in [
                (stream_push, &mut channel_push),
                (stream_email, &mut channel_email),
                (topic_push, &mut followed_push),
                (topic_email, &mut followed_email),
                (topic_participant && wildcard_enabled, &mut topic_wildcards),
                (
                    self.channel_wildcard && wildcard_enabled,
                    &mut channel_wildcards,
                ),
                (
                    topic_participant && followed_wildcard_enabled,
                    &mut followed_topic_wildcards,
                ),
                (
                    self.channel_wildcard && followed_wildcard_enabled,
                    &mut followed_channel_wildcards,
                ),
                (profile.try_get("online")?, &mut online),
                (!profile.try_get::<_, bool>("push")?, &mut push_disabled),
                (
                    !profile.try_get::<_, bool>("email_notify")?,
                    &mut email_disabled,
                ),
                (device, &mut devices),
            ] {
                if enabled {
                    users.push(member);
                }
            }
            if member != sender
                && !muted.contains(&member)
                && (stream_email
                    || topic_email
                    || mention_email
                    || (device && (stream_push || topic_push || mention_push)))
            {
                eligible.push(member);
            }
        }
        let idle = super::message_send::presence_idle(&self.tx, &eligible, self.threshold).await?;
        let bytes = serde_json::to_vec(&cached)?;
        let order = |ids: &[i32]| set_order(ids).collect::<Vec<_>>();
        let host = self.origin.split_once("://").expect("validated origin").1;
        let mut event = json!({
            "message": id, "message_dict": cached.wide_channel(profile, &self.channel_name)?,
            "type": "message", "realm_host": host, "presence_idle_user_ids": idle,
            "online_push_user_ids": order(&online),
            "dm_mention_push_disabled_user_ids": order(&push_disabled),
            "dm_mention_email_disabled_user_ids": order(&email_disabled),
            "stream_push_user_ids": order(&channel_push), "stream_email_user_ids": order(&channel_email),
            "topic_wildcard_mention_user_ids": order(&topic_wildcards),
            "stream_wildcard_mention_user_ids": order(&channel_wildcards),
            "followed_topic_push_user_ids": order(&followed_push), "followed_topic_email_user_ids": order(&followed_email),
            "topic_wildcard_mention_in_followed_topic_user_ids": order(&followed_topic_wildcards),
            "stream_wildcard_mention_in_followed_topic_user_ids": order(&followed_channel_wildcards),
            "muted_sender_user_ids": order(&muted), "all_bot_user_ids": order(&bots),
            "push_device_registered_user_ids": order(&devices), "disable_external_notifications": false,
        });
        if self.public {
            event["realm_id"] = json!(self.realm);
            event["stream_name"] = json!(self.channel_name);
            let guests: Vec<i32> = self.tx.query(
                "SELECT id FROM zulip.zerver_userprofile WHERE realm_id = $1 AND is_active AND role = 600 ORDER BY id",
                &[&self.realm],
            ).await?.iter().map(|row| row.try_get(0)).collect::<Result<_, Error>>()?;
            event["realm_guest_user_ids"] = json!(order(&guests));
        } else {
            event["invite_only"] = json!(true);
        }
        if self.web_public {
            event["is_web_public"] = json!(true);
        }
        input.add_local_fields(&mut event);
        if !self.outgoing_webhooks.is_empty() {
            super::native_outgoing_webhooks::enqueue(
                &self.tx,
                id,
                &self.outgoing_webhooks,
                &event["message_dict"],
            )
            .await?;
        }
        let channel_url_fragment = if self.named_link {
            encode_channel(self.stream, &self.channel_name, true)
        } else {
            format!("channel/{}", self.stream)
        };
        let url = format!(
            "{}/#narrow/{channel_url_fragment}/topic/{}/near/{id}",
            self.origin,
            encode_hash_component(&self.topic),
        );
        let link = if self.named_link {
            let displayed_topic = if self.topic.is_empty() {
                EMPTY_TOPIC_NAME
            } else {
                &self.topic
            };
            let mut caption = b"[#".to_vec();
            append_topic_link_label(&mut caption, self.channel_name.as_bytes());
            caption.extend_from_slice(b" > ");
            append_topic_link_label(&mut caption, displayed_topic.as_bytes());
            caption.extend_from_slice(" @ 💬](".as_bytes());
            caption.extend_from_slice(url.as_bytes());
            caption.push(b')');
            String::from_utf8(caption).expect("message link preserves valid UTF-8")
        } else {
            url.clone()
        };
        let mut topic_events = None;
        if let Some(policy) = self.automatic_visibility {
            match TopicUpdate::for_send(self.stream, &self.topic, policy)
                .apply(&self.tx, sender, self.realm)
                .await?
            {
                user_topics::Outcome::Changed(events) => topic_events = Some(events),
                user_topics::Outcome::Unchanged => {}
                user_topics::Outcome::InvalidChannel(_) => {
                    return Err("topic update lost channel access".into());
                }
            }
        }
        if let Some(removal) = &scheduled_removal {
            removal.record(&self.tx, id).await?;
        }
        cache.warm(id, bytes).await;
        uploads::commit(self.tx, self.realm, uploads).await?;
        for event in attachment_events {
            activity.notify_event(self.realm, &[sender], event).await?;
        }
        if let Some(events) = topic_events {
            let queue = queues
                .iter()
                .find_map(|(queue, users)| users.contains(&sender).then_some(*queue))
                .expect("channel sender has a queue");
            for event in events {
                activity.notify_user(queue, sender, event).await?;
            }
        }
        if let Some(recipients) = activation_recipients {
            activity
                .notify_event(
                    self.realm,
                    &recipients,
                    json!({
                        "type": "stream",
                        "op": "update",
                        "property": "is_recently_active",
                        "value": true,
                        "stream_id": self.stream,
                        "name": self.channel_name,
                    }),
                )
                .await?;
        }
        super::message_send::publish(
            activity,
            queues,
            event,
            &muted,
            &self.alerts,
            &self.mentioned,
            MentionReceipts {
                channel: self.channel_wildcard,
                topic_participants: &self.topic_participants,
                groups: Some(&self.mentioned_groups),
            },
        )
        .await?;
        cache
            .release_website_preview(id, cached.website_preview_generation)
            .await;
        activity.enqueue_thumbnails(&self.thumbnails).await?;
        if let Some(removal) = scheduled_removal {
            removal.publish(activity).await?;
        }
        Ok(Sent {
            id,
            message_url: url,
            message_link: link,
            automatic_new_visibility_policy: self.automatic_visibility,
        })
    }
}
