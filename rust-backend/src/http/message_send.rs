use std::{collections::BTreeMap, net::SocketAddr};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio_postgres::{Error, Row, Transaction};

use super::{
    ScheduledWriteConfig,
    activity::ActivityPublisher,
    attachments, channel_send,
    dm_recipient::{find_group_recipient, group_recipient},
    form::Form,
    message_alert_words,
    message_render::Snapshot,
    native_inbound_email::uploads::{self, Uploads},
    native_outgoing_webhooks, native_website_previews,
    persisted_send::{MessageWrite, Widget, write_receipts},
    scheduled_body::{Body, external_image_link, external_video_link, video_path},
    scheduled_permissions::{self, Decision, DirectPolicy},
    scheduled_previews::{self, Thumbnail},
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
    "widget_content",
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

    fn website_preview_ready_key(&self, id: i32, generation: i64) -> String {
        format!("{}website_preview_ready:{id}:{generation}", self.prefix)
    }

    pub(super) async fn release_website_preview(&self, id: i32, generation: Option<i64>) {
        if let Some(generation) = generation {
            let address = self.address;
            let key = self.website_preview_ready_key(id, generation);
            let result = tokio::task::spawn_blocking(move || {
                memcached::set_bytes_with_expiry(address, &key, 300, b"1")
            })
            .await;
            if !matches!(result, Ok(Ok(()))) {
                eprintln!("Could not release website preview {id} immediately");
            }
        }
    }

    pub(super) async fn website_preview_ready(&self, id: i32, generation: i64) -> bool {
        let address = self.address;
        let key = self.website_preview_ready_key(id, generation);
        matches!(
            tokio::task::spawn_blocking(move || memcached::contains_key(address, &key)).await,
            Ok(Ok(true))
        )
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
    BotMessage(Body),
    WebhookReply(Body),
    ProfileNotice(Body),
    Onboarding(Body, Box<super::user_create::CreatedEffects>),
}

pub(super) enum Target {
    Direct(Vec<i32>),
    DirectEmails(Vec<String>),
    Channel(channel_send::Target),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum AttachmentUse {
    Disabled,
    GiphyReply,
    ScheduledDocument,
    Native,
}

pub(super) struct Input {
    pub(super) content: String,
    pub(super) attachment_use: AttachmentUse,
    pub(super) widget: Option<Widget>,
    target: Target,
    read: Option<bool>,
    local_id: Option<String>,
    queue_id: Option<String>,
}

impl Input {
    pub fn from_form(
        form: &Form,
        limit: usize,
        native_attachments: bool,
        channel_webhooks: bool,
    ) -> Option<Self> {
        if ["method", "sender", "forged", "time"]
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
        if content.contains(['\x02', '\x03'])
            || (content.contains('@')
                && !(channel_webhooks && matches!(&target, Target::Channel(_))))
        {
            return None;
        }
        let widget = match form.value("widget_content") {
            Some(raw) => Some(Widget::choices(&serde_json::from_str::<Value>(raw).ok()?)?),
            None => None,
        };
        let content = content.into_owned();
        Some(Self {
            content,
            widget,
            attachment_use: if native_attachments {
                AttachmentUse::Native
            } else {
                AttachmentUse::Disabled
            },
            target,
            read,
            local_id: form.value("local_id").map(str::to_owned),
            queue_id: form.value("queue_id").map(str::to_owned),
        })
    }

    pub(super) fn internal_direct(content: String, recipient: i32) -> Self {
        Self::internal_direct_to(content, vec![recipient])
    }

    pub(super) fn internal_direct_to(content: String, recipients: Vec<i32>) -> Self {
        Self::internal(content, Target::Direct(recipients))
    }

    pub(super) fn internal(content: String, target: Target) -> Self {
        Self {
            content,
            attachment_use: AttachmentUse::Disabled,
            widget: None,
            target,
            read: Some(false),
            local_id: None,
            queue_id: None,
        }
    }

    pub(super) fn scheduled(
        content: &str,
        target: Target,
        read: bool,
        limit: usize,
        native_attachments: bool,
    ) -> Option<Self> {
        let content = normalize_body(content, limit).ok()?;
        // Active mentions can change receipts and notification recipients.
        if content.contains("@*") || content.contains(['\x02', '\x03']) {
            return None;
        }
        Some(Self {
            content: content.into_owned(),
            widget: None,
            attachment_use: if native_attachments {
                AttachmentUse::Native
            } else {
                AttachmentUse::ScheduledDocument
            },
            target,
            read: Some(read),
            local_id: None,
            queue_id: None,
        })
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
                .prepare(transaction, config, sender, realm, self)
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
        let webhook_reply = matches!(mode, DirectMode::WebhookReply(_));
        let disable_external_notifications =
            matches!(mode, DirectMode::Welcome | DirectMode::Onboarding(..));
        let guest_recipient = match &mode {
            DirectMode::Onboarding(_, effects) => Some(effects.target),
            DirectMode::ProfileNotice(_) => {
                let [target] = recipients else {
                    return Ok(None);
                };
                Some(*target)
            }
            _ => None,
        };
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
                        u.is_mirror_dummy, u.is_bot, u.bot_type,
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
                   AND NOT u.is_mirror_dummy AND (u.role <> 600 OR u.id = $5)
                   AND ((r.id = $2 AND (NOT u.is_bot OR $7::boolean OR (NOT $4::boolean
                       AND (u.bot_type = 1 OR (((u.bot_type = 3 AND $6::boolean)
                           OR (u.bot_type = 4 AND $8::boolean AND EXISTS (
                               SELECT FROM zulip.zerver_service service
                               WHERE service.user_profile_id=u.id AND service.name IN ('helloworld','followup','virtual_fs','giphy')
                           ))) AND u.id <> $3)))))
                        OR ($4::boolean AND u.id = $3 AND u.is_bot))
                 ORDER BY u.id",
                &[&members, &realm, &sender, &internal, &guest_recipient, &config.native_outgoing_webhooks, &webhook_reply, &config.native_embedded_bots],
            )
            .await?;
        if profiles.len() != members.len() {
            return Ok(None);
        }
        let sender_index = members.binary_search(&sender).expect("sender in DM");
        let mut outgoing_webhooks = Vec::new();
        if (config.native_outgoing_webhooks || config.native_embedded_bots)
            && !internal
            && !profiles[sender_index].try_get::<_, bool>("is_bot")?
        {
            for profile in &profiles {
                if profile.try_get::<_, bool>("is_bot")?
                    && match profile.try_get::<_, Option<i16>>("bot_type")? {
                        Some(3) => config.native_outgoing_webhooks,
                        Some(4) => config.native_embedded_bots,
                        _ => false,
                    }
                {
                    outgoing_webhooks.push(profile.try_get("id")?);
                }
            }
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
        let (rendered, effects) = match mode {
            DirectMode::BotMessage(body)
            | DirectMode::WebhookReply(body)
            | DirectMode::ProfileNotice(body) => (PreparedBody::without_attachments(body), None),
            DirectMode::Onboarding(body, effects) => {
                (PreparedBody::without_attachments(body), Some(effects))
            }
            _ => {
                let Some(rendered) = prepare_send_body(
                    &transaction,
                    config,
                    realm,
                    sender,
                    &self.content,
                    origin,
                    self.attachment_use,
                )
                .await?
                else {
                    return Ok(None);
                };
                (rendered, None)
            }
        };
        let Some(alerts) = message_alert_words::matching_recipients(
            &transaction,
            &members,
            &self.content,
            config.alert_word_lowercase.as_deref(),
        )
        .await?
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
            body: rendered.body,
            attachments: rendered.attachments,
            thumbnails: rendered.thumbnails,
            sender_index,
            outgoing_webhooks,
            members,
            profiles,
            scheduled_job: None,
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
    if config
        .cross_realm_bot_emails
        .as_deref()
        .is_some_and(|bots| {
            emails
                .iter()
                .any(|email| crate::draft_recipients::is_cross_realm_bot(email, bots))
        })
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
    Ok(snapshot.render(content.to_owned(), Some(origin), &rules))
}

pub(super) struct PreparedBody {
    pub body: Body,
    pub attachments: Vec<i64>,
    pub thumbnails: Vec<Thumbnail>,
}

impl PreparedBody {
    pub(super) fn without_attachments(body: Body) -> Self {
        Self {
            body,
            attachments: Vec::new(),
            thumbnails: Vec::new(),
        }
    }
}

pub(super) async fn prepare_send_body(
    tx: &Transaction<'_>,
    config: &ScheduledWriteConfig,
    realm: i32,
    sender: i32,
    content: &str,
    origin: &str,
    attachment_use: AttachmentUse,
) -> Result<Option<PreparedBody>, Error> {
    let Some(mut body) = render_body(tx, config, realm, sender, content, origin).await? else {
        return Ok(None);
    };
    let paths = body.uploads.iter().map(String::as_str).collect::<Vec<_>>();
    let giphy_reply = attachment_use == AttachmentUse::GiphyReply;
    let inline_external =
        config.inline_image_preview.is_some() && config.video_preview_proxy.is_some();
    let preview_source = ((attachment_use == AttachmentUse::Native
        && config.inline_image_preview.is_some()
        && !paths.is_empty())
        || (inline_external && scheduled_previews::contains_external_media(&body.html)))
    .then(|| body.html.clone());
    let attachment_ids = match (attachment_use, paths.len()) {
        (_, 0) if !content.contains("/user_uploads/") => Vec::new(),
        (AttachmentUse::ScheduledDocument, 1) => {
            let Some(thumbnails) =
                scheduled_previews::prepare(tx, realm, &mut body, config).await?
            else {
                return Ok(None);
            };
            if !thumbnails.is_empty() {
                return Ok(None);
            }
            let paths = body.uploads.iter().map(String::as_str).collect::<Vec<_>>();
            let Some(ids) = attachments::lock_owned_files(tx, &paths, sender, realm, false).await?
            else {
                return Ok(None);
            };
            ids
        }
        (AttachmentUse::Native, 1..) => {
            let Some(ids) = attachments::lock_owned_files(tx, &paths, sender, realm, true).await?
            else {
                return Ok(None);
            };
            scheduled_previews::use_native_attachment_links(&mut body);
            ids
        }
        _ => return Ok(None),
    };
    let Some(has_web_links) =
        plain_links(&body.html, &body.uploads, attachment_use, inline_external)
    else {
        return Ok(None);
    };
    let thumbnails = if let Some(preview_source) = preview_source {
        let linked = std::mem::replace(&mut body.html, preview_source);
        match scheduled_previews::prepare(tx, realm, &mut body, config).await? {
            Some(thumbnails) => thumbnails,
            None => {
                body.html = linked;
                Vec::new()
            }
        }
    } else {
        Vec::new()
    };
    if has_web_links {
        let row = tx
            .query_one(
                "SELECT realm.inline_url_embed_preview, account.is_bot, realm.inline_image_preview
             FROM zulip.zerver_realm realm JOIN zulip.zerver_userprofile account ON account.id=$2
             WHERE realm.id=$1",
                &[&realm, &sender],
            )
            .await?;
        let link_embeds: bool = row.try_get(0)?;
        let settings = native_website_previews::PreviewSettings {
            cards: link_embeds && !row.try_get::<_, bool>(1)?,
            images: row.try_get(2)?,
        };
        let urls = native_website_previews::candidates(&body.html, origin, settings);
        if !config.native_website_previews && !giphy_reply && (link_embeds || !urls.is_empty()) {
            return Ok(None);
        }
        if config.native_website_previews && !urls.is_empty() {
            body.website_previews = Some(urls.into_boxed_slice());
        }
    }
    Ok(Some(PreparedBody {
        body,
        attachments: attachment_ids,
        thumbnails,
    }))
}

fn plain_links(
    html: &str,
    expected: &std::collections::BTreeSet<String>,
    attachment_use: AttachmentUse,
    inline_external: bool,
) -> Option<bool> {
    if html.contains("<img ") || html.contains("<zulip-media ") {
        return None;
    }
    let mut has_web_links = false;
    let mut linked_files = std::collections::BTreeSet::new();
    for anchor in html.split("<a ").skip(1) {
        let (tag, _) = anchor.split_once('>')?;
        let (_, href) = tag.split_once("href=\"")?;
        let (href, _) = href.split_once('"')?;
        if let Some(path) = href.strip_prefix("/user_uploads/") {
            let path = path.split(['?', '#']).next()?;
            if !expected.contains(path)
                || (attachment_use != AttachmentUse::Native && video_path(href))
            {
                return None;
            }
            linked_files.insert(path);
        } else if href.starts_with("https://") || href.starts_with("http://") {
            let image_link = external_image_link(href);
            let inline_allowed = inline_external && (external_video_link(href) || image_link);
            let giphy_link = attachment_use == AttachmentUse::GiphyReply && image_link;
            if (video_path(href) || image_link) && !(inline_allowed || giphy_link) {
                return None;
            }
            has_web_links = true;
        } else if !href.starts_with('#') && !href.starts_with("mailto:") {
            return None;
        }
    }
    (linked_files.len() == expected.len()).then_some(has_web_links)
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
    pub(super) fn for_scheduled_job(
        self,
        job: super::scheduled_delivery::Completion,
        recipient: i32,
        has_attachment: bool,
    ) -> Option<Self> {
        match self {
            Self::Direct(prepared) if !has_attachment || !prepared.attachments.is_empty() => {
                Some(Self::Direct(prepared.for_scheduled_job(job)))
            }
            Self::Direct(_) => None,
            Self::Channel(prepared) => prepared
                .for_scheduled_job(job, recipient, has_attachment)
                .map(Self::Channel),
        }
    }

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
    attachments: Vec<i64>,
    thumbnails: Vec<Thumbnail>,
    members: Vec<i32>,
    profiles: Vec<Row>,
    sender_index: usize,
    outgoing_webhooks: Vec<i32>,
    scheduled_job: Option<super::scheduled_delivery::Completion>,
}

struct WrittenDirect {
    id: i32,
    website_preview_generation: Option<i64>,
    bytes: Vec<u8>,
    attachment_events: Vec<Value>,
    event: Value,
    muted: Vec<i32>,
}

pub(super) struct DirectNotice {
    message: WrittenDirect,
    pub recipients: Vec<i32>,
    alerts: Vec<i32>,
}

impl DirectNotice {
    pub(super) async fn warm(&mut self, cache: &MessageSendCache) {
        cache
            .warm(self.message.id, std::mem::take(&mut self.message.bytes))
            .await;
    }

    pub(super) async fn publish(
        self,
        activity: &ActivityPublisher,
        queues: BTreeMap<&str, Vec<i32>>,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        publish(
            activity,
            queues,
            self.message.event,
            &self.message.muted,
            &self.alerts,
            &[],
            MentionReceipts::default(),
        )
        .await
    }
}

pub(super) struct AccountNotices {
    welcome: DirectNotice,
    effects: Box<super::user_create::CreatedEffects>,
}

pub(super) struct AccountQueues<'a> {
    welcome: BTreeMap<&'a str, Vec<i32>>,
    notifications: Vec<BTreeMap<&'a str, Vec<i32>>>,
}

impl AccountNotices {
    pub(super) async fn queues<'a>(
        &self,
        activity: &'a ActivityPublisher,
        realm: i32,
    ) -> Option<AccountQueues<'a>> {
        let welcome = activity
            .notification_queues(realm, &self.welcome.recipients)
            .await?;
        let notifications = self.effects.queues(activity, realm).await?;
        Some(AccountQueues {
            welcome,
            notifications,
        })
    }

    pub(super) async fn warm(&mut self, cache: &MessageSendCache) {
        self.welcome.warm(cache).await;
    }

    pub(super) async fn publish(
        self,
        activity: &ActivityPublisher,
        queues: AccountQueues<'_>,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        self.effects.publish(activity, queues.notifications).await?;
        self.welcome.publish(activity, queues.welcome).await
    }
}

impl<'a> PreparedDirect<'a> {
    pub(super) fn for_scheduled_job(mut self, job: super::scheduled_delivery::Completion) -> Self {
        self.scheduled_job = Some(job);
        self
    }

    pub(super) async fn send(
        self,
        input: &Input,
        client: (i32, &str),
        cache: &MessageSendCache,
        activity: &ActivityPublisher,
    ) -> Result<(i32, String), Box<dyn std::error::Error + Send + Sync>> {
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
    ) -> Result<(i32, String), Box<dyn std::error::Error + Send + Sync>> {
        let realm = self.realm;
        let ordered = self.ordered_recipients();
        let queues = activity
            .notification_queues(realm, &ordered)
            .await
            .ok_or("no message recipient queues")?;
        let scheduled_removal =
            super::scheduled_delivery::Removal::prepare(self.scheduled_job, activity, realm)
                .await?;
        let account_queues = if let Some(effects) = self.effects.as_deref() {
            effects
                .queues(activity, realm)
                .await
                .ok_or("no account creation queues")?
        } else {
            Vec::new()
        };
        let stored = self.write_message(input, client, cache).await?;
        let id = stored.id;

        if let Some(removal) = &scheduled_removal {
            removal.record(&self.transaction, id).await?;
        }
        cache.warm(id, stored.bytes).await;
        uploads::commit(self.transaction, realm, uploads).await?;
        for event in stored.attachment_events {
            activity
                .notify_event(realm, &[self.members[self.sender_index]], event)
                .await?;
        }
        if let Some(effects) = self.effects {
            effects.publish(activity, account_queues).await?;
        }
        publish(
            activity,
            queues,
            stored.event,
            &stored.muted,
            &self.alerts,
            &[],
            MentionReceipts::default(),
        )
        .await?;
        cache
            .release_website_preview(id, stored.website_preview_generation)
            .await;
        activity.enqueue_thumbnails(&self.thumbnails).await?;
        if let Some(removal) = scheduled_removal {
            removal.publish(activity).await?;
        }
        let slug = encode_user_ids(self.members.into_iter().map(i64::from).collect(), true);
        Ok((id, format!("{}/#narrow/{slug}/near/{id}", self.origin)))
    }

    pub(super) async fn stage_account(
        self,
        input: &Input,
        client: i32,
        cache: &MessageSendCache,
    ) -> Result<(Transaction<'a>, AccountNotices), Box<dyn std::error::Error + Send + Sync>> {
        if !self.internal || self.scheduled_job.is_some() || !self.attachments.is_empty() {
            return Err("expected an internal welcome message".into());
        }
        if self.effects.is_none() {
            return Err("expected account creation effects".into());
        }
        let message = self
            .write_message(input, (client, "Internal"), cache)
            .await?;
        let welcome = DirectNotice {
            message,
            recipients: self.ordered_recipients(),
            alerts: self.alerts,
        };
        Ok((
            self.transaction,
            AccountNotices {
                welcome,
                effects: self.effects.expect("checked account creation effects"),
            },
        ))
    }

    pub(super) async fn stage_notice(
        self,
        input: &Input,
        client: i32,
        cache: &MessageSendCache,
    ) -> Result<(Transaction<'a>, DirectNotice), Box<dyn std::error::Error + Send + Sync>> {
        if !self.internal
            || self.effects.is_some()
            || self.scheduled_job.is_some()
            || !self.attachments.is_empty()
        {
            return Err("expected an internal direct notice without other message effects".into());
        }
        let message = self
            .write_message(input, (client, "Internal"), cache)
            .await?;
        let notice = DirectNotice {
            message,
            recipients: self.ordered_recipients(),
            alerts: self.alerts,
        };
        Ok((self.transaction, notice))
    }

    fn ordered_recipients(&self) -> Vec<i32> {
        let sender = self.members[self.sender_index];
        // Django sends to the sender first to reduce the latency of the local echo.
        let others: Vec<_> = self
            .members
            .iter()
            .copied()
            .filter(|id| *id != sender)
            .collect();
        std::iter::once(sender).chain(set_order(&others)).collect()
    }

    async fn write_message(
        &self,
        input: &Input,
        client: (i32, &str),
        cache: &MessageSendCache,
    ) -> Result<WrittenDirect, Box<dyn std::error::Error + Send + Sync>> {
        let profile = &self.profiles[self.sender_index];
        let user = self.members[self.sender_index];
        let realm = self.realm;
        let recipient = group_recipient(&self.transaction, &self.members)
            .await?
            .ok_or("missing DM recipient")?;
        let cached = MessageWrite {
            sender: user,
            sender_realm: profile.try_get("realm_id")?,
            realm,
            recipient,
            body: &self.body,
            has_attachment: !self.attachments.is_empty(),
            widget: input.widget.as_ref(),
            client: client.0,
            client_name: client.1,
        }
        .direct(&self.transaction)
        .await?;
        let id = cached.id;
        let mut attachment_events = Vec::with_capacity(self.attachments.len());
        for attachment in self.attachments.iter().copied() {
            attachment_events.push(
                attachments::claim_file(&self.transaction, attachment, id, realm, false).await?,
            );
        }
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
            "all_bot_user_ids": selected("is_bot", true)?,
            "push_device_registered_user_ids": selected("device", true)?,
            "disable_external_notifications": self.disable_external_notifications,
        });
        input.add_local_fields(&mut event);
        if !self.outgoing_webhooks.is_empty() {
            native_outgoing_webhooks::enqueue(
                &self.transaction,
                id,
                &self.outgoing_webhooks,
                &event["message_dict"],
            )
            .await?;
        }
        Ok(WrittenDirect {
            id,
            website_preview_generation: cached.website_preview_generation,
            bytes,
            attachment_events,
            event,
            muted,
        })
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
                && !profile.try_get::<_, bool>("is_bot")?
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

#[derive(Default)]
pub(super) struct MentionReceipts<'a> {
    pub channel: bool,
    pub topic_participants: &'a [i32],
    pub groups: Option<&'a BTreeMap<i32, i64>>,
}

pub(super) async fn publish(
    activity: &ActivityPublisher,
    queues: BTreeMap<&str, Vec<i32>>,
    event: Value,
    muted: &[i32],
    alerts: &[i32],
    mentioned: &[i32],
    mentions: MentionReceipts<'_>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    for (queue, recipients) in queues {
        let users = recipients
            .into_iter()
            .map(|id| {
                let flags = [
                    (muted.contains(&id), "read"),
                    (alerts.contains(&id), "has_alert_word"),
                    (mentioned.contains(&id), "mentioned"),
                    (mentions.channel, "stream_wildcard_mentioned"),
                    (
                        mentions.topic_participants.binary_search(&id).is_ok(),
                        "topic_wildcard_mentioned",
                    ),
                ]
                .into_iter()
                .filter_map(|(present, label)| present.then_some(label))
                .collect::<Vec<_>>();
                let group = mentions.groups.and_then(|groups| groups.get(&id));
                json!({"id": id, "flags": flags, "mentioned_user_group_id": group})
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
