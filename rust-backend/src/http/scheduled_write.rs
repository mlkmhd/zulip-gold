use std::time::SystemTime;

use tokio_postgres::{Error, Transaction};

use super::{
    ScheduledWriteConfig,
    dm_recipient::group_recipient,
    form::Form,
    reminder_write::ReminderWrite,
    scheduled_attachments,
    scheduled_body::{Body, Linkifiers},
    scheduled_bot_alert::BotAlert,
    scheduled_mentions::Mentions,
    scheduled_messages::{self, JobKind},
    scheduled_permissions::{self, ChannelError, Decision, DirectError, DirectPolicy},
    scheduled_previews::{self, Thumbnail},
    scheduled_recipients::invalid_user,
};
use crate::{
    client_defaults::default_read_by_sender,
    draft_text::{BodyError, normalize_body, truncate},
    message_topic::{normalize_channel_topic, validate_topic},
    scheduled_fields::ScheduledJob,
    scheduled_input::{self, ArgumentKind, ScheduledArgument},
    scheduled_validation::{
        PatchHeaderError, RecipientError, classify_patch_header, classify_recipient,
    },
};

const STREAM: i16 = 2;
const DM_GROUP: i16 = 3;
const MAX_TOPIC_LENGTH: usize = 60;

#[derive(Clone)]
enum Target {
    Direct(Vec<i32>),
    Channel(i64),
}

pub(super) enum Destination {
    Direct(Vec<i32>, DirectPolicy),
    Resolved(Resolved),
}

pub(super) struct ScheduledWrite {
    pub id: Option<i64>,
    pub timestamp: Option<i64>,
    target: Option<Target>,
    explicit_type: Option<&'static str>,
    topic: Option<String>,
    read_by_sender: Option<bool>,
    content: Option<String>,
    config: ScheduledWriteConfig,
}

impl ScheduledWrite {
    pub(super) fn reminder(sender: i32, content: String, config: ScheduledWriteConfig) -> Self {
        Self {
            id: None,
            timestamp: None,
            target: Some(Target::Direct(vec![sender])),
            explicit_type: Some("direct"),
            topic: None,
            read_by_sender: Some(false),
            content: Some(content),
            config,
        }
    }

    pub fn from_form(form: &Form, id: Option<i64>, config: ScheduledWriteConfig) -> Option<Self> {
        // A physical POST can override the method before endpoint dispatch.
        if id.is_none() && form.post_value("method").is_some() {
            return None;
        }
        let timestamp = match form.value("scheduled_delivery_timestamp") {
            Some(_) => Some(scheduled_messages::timestamp(form)?),
            None if id.is_some() => None,
            None => return None,
        };
        let topic = match (form.value("topic"), form.value("subject")) {
            (None, None) => None,
            (Some(value), None) | (None, Some(value)) if config.channels => {
                Some(value.trim().to_owned())
            }
            _ => return None,
        };
        let explicit_type = match form.value("type") {
            Some("direct" | "private") => Some("direct"),
            Some("channel" | "stream") if config.channels => Some("channel"),
            None if id.is_some() => None,
            _ => return None,
        };
        // The schema allows both shapes. For edits without an explicit
        // type, their meaning depends on the locked job.
        let target = match form.value("to") {
            None if id.is_some() => None,
            None => return None,
            Some(raw) => Some(
                match scheduled_input::parse(raw, ArgumentKind::Recipients)? {
                    ScheduledArgument::Recipients(ids) => Target::Direct(
                        ids.into_iter()
                            .map(i32::try_from)
                            .collect::<Result<_, _>>()
                            .ok()?,
                    ),
                    ScheduledArgument::Integer(id)
                        if config.channels || explicit_type.is_some() =>
                    {
                        Target::Channel(id)
                    }
                    _ => return None,
                },
            ),
        };
        let read_by_sender = match form.value("read_by_sender").filter(|_| id.is_none()) {
            Some(raw) => {
                let ScheduledArgument::Boolean(value) =
                    scheduled_input::parse(raw, ArgumentKind::Boolean)?
                else {
                    return None;
                };
                Some(value)
            }
            None => None,
        };
        let content = match form.value("content") {
            Some(content) => Some(content.to_owned()),
            None if id.is_some() => None,
            None => return None,
        };
        Some(Self {
            id,
            timestamp,
            target,
            explicit_type,
            topic,
            read_by_sender,
            content,
            config,
        })
    }

    fn patch_header_error(&self) -> Option<&'static str> {
        let error = classify_patch_header(
            self.explicit_type,
            self.target.is_some(),
            self.topic.is_some(),
            self.content.is_some(),
            self.timestamp.is_some(),
        )
        .expect("type checked while parsing")
        .err()?;
        Some(match error {
            PatchHeaderError::NothingToChange => "Nothing to change",
            PatchHeaderError::RecipientRequired => {
                "Recipient required when updating type of scheduled message."
            }
            PatchHeaderError::TopicRequired => {
                "Topic required when updating scheduled message type to channel."
            }
        })
    }

    fn recipient_error(&self, previous_type: Option<i16>) -> Option<&'static str> {
        let length = match self.target.as_ref()? {
            Target::Direct(ids) => Some(ids.len()),
            Target::Channel(_) => None,
        };
        let kind = self
            .explicit_type
            .unwrap_or(if previous_type == Some(STREAM) {
                "channel"
            } else {
                "direct"
            });
        match classify_recipient(kind, length) {
            Err(RecipientError::ChannelList) => Some("Invalid data type for channel ID"),
            Err(RecipientError::DirectInteger) => Some("Invalid data type for recipients"),
            Err(RecipientError::EmptyDirectList) => Some("Message must have recipients"),
            Err(RecipientError::InvalidType) => unreachable!("type checked while parsing"),
            Ok(_) if previous_type.is_none() && kind == "channel" && self.topic.is_none() => {
                Some("Missing topic")
            }
            Ok(_) => None,
        }
    }

    // Before charging quota or publishing activity, decide whether the complete
    // request can be handled here. Hold an edit lock through validation and save.
    pub async fn prepare<'a>(
        &self,
        transaction: Transaction<'a>,
        sender: i32,
        realm: i32,
        locales: &super::locale::Locales,
    ) -> Result<Preparation<'a>, Error> {
        if self.id.is_some()
            && let Some(reason) = self.patch_header_error()
        {
            return Ok(Preparation::BadHeader(reason));
        }
        let mut previous_content: Option<String> = None;
        let mut target = self.target.clone();
        let mut topic = self.topic.clone();
        if let Some(id) = self.id {
            let Some(job) = transaction.query_opt(
                "SELECT m.failed, m.delivered, m.content, m.recipient_id, m.stream_id, m.subject, r.type
                 FROM zulip.zerver_scheduledmessage m
                 JOIN zulip.zerver_recipient r ON r.id = m.recipient_id
                 WHERE m.id = $1 AND m.sender_id = $2 AND m.realm_id = $3 AND m.delivery_type = 1
                 FOR NO KEY UPDATE OF m",
                &[&id, &sender, &realm],
            ).await? else {
                return Ok(Preparation::Missing);
            };
            let kind: i16 = job.try_get("type")?;
            if !matches!(kind, STREAM | DM_GROUP) || (kind == STREAM && !self.config.channels) {
                return Ok(Preparation::Delegate);
            }
            if job.try_get::<_, bool>("delivered")? {
                return Ok(Preparation::Delivered);
            }
            if job.try_get::<_, bool>("failed")? && self.timestamp.is_none() {
                return Ok(Preparation::NeedsTime);
            }
            if let Some(reason) = self.recipient_error(Some(kind)) {
                return Ok(Preparation::Rejected(reason));
            }
            let recipient: i32 = job.try_get("recipient_id")?;
            let stream: Option<i64> = job.try_get("stream_id")?;
            let previous_topic: String = job.try_get("subject")?;
            // A topic-only edit bypasses check_message in Django. It neither
            // maps legacy empty-topic aliases nor changes a direct message.
            if target.is_none() && self.content.is_none() {
                let topic = if kind == STREAM {
                    let Some(raw) = topic else {
                        return Ok(Preparation::Delegate);
                    };
                    if let Err(index) = validate_topic(&raw) {
                        return Ok(Preparation::ChannelError(ChannelError::InvalidTopic(index)));
                    }
                    truncate(&raw, MAX_TOPIC_LENGTH, "...").into_owned()
                } else {
                    previous_topic
                };
                return Ok(Preparation::Ready(Prepared {
                    transaction,
                    body: None,
                    alert: None,
                    thumbnails: Vec::new(),
                    sender,
                    realm,
                    destination: Destination::Resolved(Resolved {
                        recipient,
                        stream,
                        topic,
                        self_dm: false,
                    }),
                }));
            }
            if self.content.is_none() {
                previous_content = Some(job.try_get("content")?);
            }
            if target.is_none() {
                target = Some(if kind == STREAM {
                    let Some(stream) = stream else {
                        return Ok(Preparation::Delegate);
                    };
                    Target::Channel(stream)
                } else {
                    let members = transaction.query(
                        "SELECT user_profile_id FROM zulip.zerver_subscription WHERE recipient_id = $1",
                        &[&recipient],
                    ).await?.iter().map(|row| row.try_get(0)).collect::<Result<Vec<i32>, _>>()?;
                    if !members.contains(&sender) {
                        return Ok(Preparation::Delegate);
                    }
                    Target::Direct(members)
                });
            }
            topic.get_or_insert(previous_topic);
        } else if let Some(reason) = self.recipient_error(None) {
            return Ok(Preparation::Rejected(reason));
        }
        let target = target.expect("creation or locked job supplies target");
        let raw = self
            .content
            .as_deref()
            .or(previous_content.as_deref())
            .expect("content supplied by request or locked job");
        let bots = self.config.cross_realm_bot_emails.as_deref();
        let content = match normalize_body(raw, self.config.max_message_length) {
            Ok(content) => content.into_owned(),
            Err(error) => {
                // Addressee.legacy_build validates the recipient IDs or
                // topic before check_message normalizes the body. Neither
                // group creation nor posting policy runs for a bad body.
                match &target {
                    Target::Direct(ids) => {
                        if let Some(result) =
                            invalid_user(&transaction, realm, ids, self.target.is_some(), bots)
                                .await?
                        {
                            return Ok(result);
                        }
                    }
                    Target::Channel(_) => {
                        let raw = topic.as_deref().expect("channel has a topic");
                        if let Err(index) = normalize_channel_topic(raw, "general chat") {
                            return Ok(Preparation::ChannelError(ChannelError::InvalidTopic(
                                index,
                            )));
                        }
                    }
                }
                return Ok(Preparation::Rejected(match error {
                    BodyError::Empty => "Message must not be empty",
                    BodyError::NullByte => "Message must not contain null bytes",
                }));
            }
        };
        let emoji = match &self.config.emoji {
            Some(catalog) => {
                // Removing Markdown control bytes may create new names or emoticons
                // that were absent when Django selected its DB snapshot.
                if content.contains([':', ';', '<']) && content.contains(['\x02', '\x03']) {
                    return Ok(Preparation::Delegate);
                }
                catalog
                    .for_message(&transaction, realm, sender, &content)
                    .await?
            }
            None => Default::default(),
        };
        // Whitespace normalization can join a fence split by control bytes.
        let language = if content.contains("```")
            || content.contains("~~~")
            || content.contains(['\x02', '\x03'])
        {
            transaction
                .query_one(
                    "SELECT default_code_block_language FROM zulip.zerver_realm WHERE id = $1",
                    &[&realm],
                )
                .await?
                .try_get::<_, String>(0)?
        } else {
            String::new()
        };
        let Some(mentions) = Mentions::load(&transaction, realm, sender, &content, bots).await?
        else {
            return Ok(Preparation::Delegate);
        };
        let filters = transaction
            .query(
                r#"SELECT pattern, url_template FROM zulip.zerver_realmfilter
               WHERE realm_id = $1 ORDER BY "order""#,
                &[&realm],
            )
            .await?;
        let mut rules = Linkifiers::default();
        for filter in &filters {
            rules.add(filter.try_get(0)?, filter.try_get(1)?);
        }
        // Absolute upload links use the authenticated realm's canonical
        // origin. The proxy host and its TLS scheme may be different.
        let Some(mut body) = Body::render_with_rules(
            content,
            self.config.realm_urls.get(&realm).map(String::as_str),
            &emoji,
            &language,
            &mentions,
            &rules,
        ) else {
            return Ok(Preparation::Delegate);
        };
        let Some(thumbnails) = scheduled_previews::prepare(
            &transaction,
            realm,
            &mut body,
            self.config.inline_image_preview,
        )
        .await?
        else {
            return Ok(Preparation::Delegate);
        };
        let mut alert = None;
        let destination = match target {
            Target::Direct(mut members) => {
                let requested = match &self.target {
                    Some(Target::Direct(ids)) => Some(ids.as_slice()),
                    _ => None,
                };
                members.push(sender);
                members.sort_unstable();
                members.dedup();
                match scheduled_permissions::check(
                    &transaction,
                    sender,
                    realm,
                    &members,
                    requested,
                    bots,
                )
                .await?
                {
                    Decision::Delegate => {
                        if let Some(result) = invalid_user(
                            &transaction,
                            realm,
                            requested.unwrap_or(&members),
                            requested.is_some(),
                            bots,
                        )
                        .await?
                        {
                            return Ok(result);
                        }
                        return Ok(Preparation::Delegate);
                    }
                    Decision::Denied(DirectError::Inaccessible) => {
                        return Ok(Preparation::Rejected(
                            "You do not have permission to access some of the recipients.",
                        ));
                    }
                    Decision::Denied(DirectError::CrossRealm) => {
                        return Ok(Preparation::Rejected(
                            "You can't send direct messages outside of your organization.",
                        ));
                    }
                    Decision::Denied(DirectError::Deactivated(email)) => {
                        return Ok(Preparation::DeactivatedUser(email));
                    }
                    Decision::Checked(policy) => Destination::Direct(members, policy),
                }
            }
            Target::Channel(stream) => {
                let raw = topic.expect("channel has a topic");
                let normalized = match normalize_channel_topic(&raw, "general chat") {
                    Ok(topic) => topic,
                    Err(index) => {
                        return Ok(Preparation::ChannelError(ChannelError::InvalidTopic(index)));
                    }
                };
                let checked = truncate(normalized, MAX_TOPIC_LENGTH, "...");
                let mut alert_target = None;
                let recipient = scheduled_permissions::channel(
                    &transaction,
                    sender,
                    realm,
                    stream,
                    &checked,
                    &mut alert_target,
                )
                .await?;
                if let Some(target) = alert_target {
                    let Some(prepared) = BotAlert::prepare(
                        &transaction,
                        &self.config,
                        locales,
                        &rules,
                        sender,
                        target,
                        stream,
                    )
                    .await?
                    else {
                        return Ok(Preparation::Delegate);
                    };
                    alert = Some(Box::new(prepared));
                }
                let recipient = match recipient {
                    Decision::Delegate => return Ok(Preparation::Delegate),
                    Decision::Denied(error) => {
                        if let Some(alert) = alert {
                            return Ok(Preparation::OwnerAlert(
                                transaction,
                                alert,
                                error,
                                Vec::new(),
                            ));
                        }
                        return Ok(Preparation::ChannelError(error));
                    }
                    Decision::Checked(recipient) => recipient,
                };
                if let Some(error) = scheduled_permissions::check_wildcards(
                    &transaction,
                    sender,
                    realm,
                    recipient,
                    &checked,
                    body.wildcards(),
                )
                .await?
                {
                    // Creation renders outside the save transaction. A
                    // rejected edit instead rolls back thumbnail jobs.
                    if let Some(alert) = alert {
                        return Ok(Preparation::OwnerAlert(
                            transaction,
                            alert,
                            error,
                            thumbnails,
                        ));
                    }
                    if self.id.is_none() && !thumbnails.is_empty() {
                        return Ok(Preparation::RejectedAfterRender(error, thumbnails));
                    }
                    return Ok(Preparation::ChannelError(error));
                }
                // Without a recipient change, Django stores the edited topic
                // verbatim after validation and truncation.
                let topic = if self.target.is_some() {
                    checked.into_owned()
                } else {
                    if let Err(index) = validate_topic(&raw) {
                        return Ok(Preparation::ChannelError(ChannelError::InvalidTopic(index)));
                    }
                    truncate(&raw, MAX_TOPIC_LENGTH, "...").into_owned()
                };
                Destination::Resolved(Resolved {
                    recipient,
                    stream: Some(stream),
                    topic,
                    self_dm: false,
                })
            }
        };
        Ok(Preparation::Ready(Prepared {
            transaction,
            alert,
            // A recipient-only edit can revalidate a now-restricted
            // group. Retain the denial until addressing is complete.
            body: (self.content.is_some() || body.denied_group().is_some()).then_some(body),
            thumbnails,
            destination,
            sender,
            realm,
        }))
    }
}

// A rejected send may still notify a bot owner. Delay all writes until
// after normal activity and quota accounting.
pub(super) enum Preparation<'a> {
    Delegate,
    Missing,
    Delivered,
    NeedsTime,
    BadHeader(&'static str),
    InvalidUser(i32),
    DeactivatedUser(String),
    Rejected(&'static str),
    ChannelError(ChannelError),
    OwnerAlert(Transaction<'a>, Box<BotAlert>, ChannelError, Vec<Thumbnail>),
    RejectedAfterRender(ChannelError, Vec<Thumbnail>),
    Ready(Prepared<'a>),
}

pub(super) struct Prepared<'a, D = Destination> {
    transaction: Transaction<'a>,
    alert: Option<Box<BotAlert>>,
    pub thumbnails: Vec<Thumbnail>,
    body: Option<Body>,
    destination: D,
    sender: i32,
    realm: i32,
}

pub(super) struct Resolved {
    recipient: i32,
    stream: Option<i64>,
    topic: String,
    self_dm: bool,
}

pub(super) enum Resolution<'a> {
    Ready(Prepared<'a, Resolved>),
    Denied(&'static str),
    GroupMentionDenied(String, Vec<Thumbnail>),
    MissingRecipient,
}

impl<'a> Prepared<'a> {
    pub async fn start_alert<'b>(
        &mut self,
        database: &super::database::Database,
        activity: &'b super::activity::ActivityPublisher,
        create: bool,
    ) -> Result<
        Option<super::scheduled_bot_alert::Notification<'b>>,
        Box<dyn std::error::Error + Send + Sync>,
    > {
        let Some(alert) = self.alert.take() else {
            return Ok(None);
        };
        if create {
            let mut writer = database.independent_writer().await?;
            let tx = writer.transaction().await?;
            let notification = alert.write(&tx, activity).await?;
            tx.commit().await?;
            notification.publish().await?;
            Ok(None)
        } else {
            Ok(Some(alert.write(&self.transaction, activity).await?))
        }
    }

    // Resolve only after authentication, quota, activity and delivery time
    // checks. Creating a group is observable even on some rejected POSTs.
    pub async fn resolve(self, create: bool) -> Result<Resolution<'a>, Error> {
        let tx = self.transaction;
        let destination = match self.destination {
            Destination::Direct(members, policy) => {
                let Some(recipient) = group_recipient(&tx, &members).await? else {
                    return Ok(Resolution::MissingRecipient);
                };
                if let Some(reason) = policy.rejection(&tx, self.realm, recipient).await? {
                    // check_schedule_message resolves the DM group before
                    // do_schedule_messages. edit_scheduled_message wraps
                    // the entire operation in a single transaction.
                    if create {
                        tx.commit().await?;
                    } else {
                        tx.rollback().await?;
                    }
                    return Ok(Resolution::Denied(reason));
                }
                Resolved {
                    recipient,
                    stream: None,
                    topic: "\x07".to_owned(),
                    self_dm: members.len() == 1,
                }
            }
            Destination::Resolved(destination) => destination,
        };
        // The group permission check follows addressing, including DM
        // group creation. Only a POST can retain the group and any
        // thumbnail work after the mention is rejected.
        if let Some(name) = self.body.as_ref().and_then(Body::denied_group) {
            if create {
                tx.commit().await?;
                return Ok(Resolution::GroupMentionDenied(
                    name.to_owned(),
                    self.thumbnails,
                ));
            }
            tx.rollback().await?;
            return Ok(Resolution::GroupMentionDenied(name.to_owned(), Vec::new()));
        }
        Ok(Resolution::Ready(Prepared {
            transaction: tx,
            destination,
            sender: self.sender,
            realm: self.realm,
            body: self.body,
            alert: None,
            thumbnails: self.thumbnails,
        }))
    }
}

impl Prepared<'_, Resolved> {
    pub async fn save_message(
        self,
        request: &ScheduledWrite,
        client: i32,
        delivery: Option<SystemTime>,
    ) -> Result<(i64, ScheduledJob), Error> {
        self.save(request.id, request.read_by_sender, None, client, delivery)
            .await
    }

    pub async fn save_reminder(
        self,
        request: &ReminderWrite,
        client: i32,
        delivery: SystemTime,
    ) -> Result<(i64, ScheduledJob), Error> {
        self.save(None, Some(false), Some(request), client, Some(delivery))
            .await
    }

    async fn save(
        self,
        id: Option<i64>,
        read_by_sender: Option<bool>,
        reminder: Option<&ReminderWrite>,
        client: i32,
        delivery: Option<SystemTime>,
    ) -> Result<(i64, ScheduledJob), Error> {
        let tx = self.transaction;
        let Resolved {
            recipient,
            stream,
            topic,
            self_dm,
        } = self.destination;
        let kind = if reminder.is_some() {
            JobKind::Reminder
        } else {
            JobKind::Message
        };
        let editing = id.is_some();
        let id = if let Some(id) = id {
            let (content, rendered) = self
                .body
                .as_ref()
                .map(|body| (Some(&body.content), Some(&body.html)))
                .unwrap_or_default();
            tx.query_one(
                "UPDATE zulip.zerver_scheduledmessage
                 SET recipient_id = $1, sending_client_id = $2,
                     content = COALESCE($3, content), rendered_content = COALESCE($4, rendered_content),
                     scheduled_timestamp = COALESCE($5, scheduled_timestamp),
                     failure_message = CASE WHEN failed THEN NULL ELSE failure_message END,
                     failed = false, stream_id = $8, subject = $9
                 WHERE id = $6 AND sender_id = $7 AND delivery_type = 1 AND NOT delivered
                 RETURNING id",
                &[&recipient, &client, &content, &rendered, &delivery, &id, &self.sender, &stream, &topic],
            ).await?;
            id
        } else {
            let body = self.body.as_ref().expect("creation requires content");
            let read = match read_by_sender {
                Some(value) => value,
                None if self_dm => false,
                None => {
                    let row = tx
                        .query_one(
                            "SELECT name FROM zulip.zerver_client WHERE id = $1",
                            &[&client],
                        )
                        .await?;
                    default_read_by_sender(&row.try_get::<_, &str>(0)?.to_lowercase(), false)
                }
            };
            let target = reminder.map(|input| input.target);
            let note = reminder.map(|input| input.note.as_str());
            tx.query_one(
                "INSERT INTO zulip.zerver_scheduledmessage
                 (sender_id, recipient_id, realm_id, sending_client_id, subject, content, rendered_content,
                  scheduled_timestamp, request_timestamp, read_by_sender, delivery_type,
                  delivered, failed, has_attachment, stream_id, reminder_target_message_id, reminder_note)
                 VALUES ($1, $2, $3, $4, $9, $5, $6, $7, clock_timestamp(), $8, $11,
                         false, false, false, $10, $12, $13)
                 RETURNING id",
                &[&self.sender, &recipient, &self.realm, &client, &body.content, &body.html,
                  &delivery, &read, &topic, &stream, &(kind as i16), &target, &note],
            ).await?.try_get(0)?
        };
        if let Some(body) = &self.body
            && (editing || !body.uploads.is_empty())
        {
            scheduled_attachments::sync(&tx, id, self.sender, self.realm, &body.uploads).await?;
        }
        let job = scheduled_messages::read_job(&tx, self.sender, id, kind).await?;
        tx.commit().await?;
        Ok((id, job))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(channels: bool) -> ScheduledWriteConfig {
        ScheduledWriteConfig {
            bot_alerts: None,
            inline_image_preview: None,
            max_message_length: 10000,
            reminder_note_limit: None,
            channels,
            cross_realm_bot_emails: None,
            realm_urls: Default::default(),
            emoji: None,
        }
    }

    fn parse(query: &str, channels: bool, id: Option<i64>) -> Option<ScheduledWrite> {
        let form = Form::from_query(Some(query)).ok()?;
        ScheduledWrite::from_form(&form, id, config(channels))
    }

    #[test]
    fn extra_parameters_do_not_mask_edits() {
        let timestamp = "scheduled_delivery_timestamp=2000000000";
        for field in ["topic", "subject", "type", "content", "to"] {
            let query = format!("{timestamp}&extra=1&{field}=");
            let form = Form::from_query(Some(&query)).ok().unwrap();
            assert!(scheduled_messages::reschedule_timestamp(&form).is_none());
        }
        let query = format!("{timestamp}&read_by_sender=invalid&extra=1");
        let form = Form::from_query(Some(&query)).ok().unwrap();
        assert_eq!(
            scheduled_messages::reschedule_timestamp(&form),
            Some(2000000000)
        );
        let input = parse("content=hi&read_by_sender=invalid", true, Some(1)).unwrap();
        assert_eq!(input.read_by_sender, None);
        assert!(
            parse(
                &format!("type=direct&content=hi&to=[1]&{query}"),
                true,
                None
            )
            .is_none()
        );
    }

    #[tokio::test]
    async fn method_override_stays_on_django_and_patch_client_is_query_only() {
        use axum::{body::Body, http::Request};
        let request = Request::builder()
            .header("content-type", "application/x-www-form-urlencoded")
            .method("POST")
            .body(Body::from("method=GET&type=direct&content=hi&to=[1]&scheduled_delivery_timestamp=2000000000&client=ignored"))
            .unwrap();
        let form = scheduled_messages::write_form(request).await.unwrap();
        assert!(ScheduledWrite::from_form(&form, None, config(true)).is_none());
        let processed = scheduled_messages::processed_parameters(&form, false);
        let ignored: Vec<_> = form.ignored_parameters(&processed).into_iter().collect();
        assert_eq!(ignored, ["client", "method"]);
    }

    #[test]
    fn channel_fields_require_the_channel_switch() {
        let post = "type=stream&to=10&subject=News&content=Hello&scheduled_delivery_timestamp=1000";
        assert!(parse(post, false, None).is_none());
        assert!(parse(post, true, None).is_some());
        assert!(parse("topic=Hello", false, Some(1)).is_none());
        assert!(parse("topic=Hello", true, Some(1)).is_some());
        for invalid in [
            "topic=New&subject=Old",
            "type=invalid",
            "to=[false]",
            "to=1.5",
        ] {
            assert!(parse(invalid, true, Some(1)).is_none(), "{invalid}");
        }
    }

    #[test]
    fn checks_patch_header_before_target_shape() {
        for (fields, message) in [
            ("", "Nothing to change"),
            (
                "type=channel",
                "Recipient required when updating type of scheduled message.",
            ),
            (
                "type=stream&to=[]",
                "Topic required when updating scheduled message type to channel.",
            ),
        ] {
            let input = parse(fields, true, Some(1)).unwrap();
            assert_eq!(input.patch_header_error(), Some(message));
        }
    }

    #[test]
    fn checks_explicit_or_inherited_recipient_type() {
        for (fields, previous, message) in [
            (
                "type=channel&to=[10]&topic=News",
                DM_GROUP,
                "Invalid data type for channel ID",
            ),
            (
                "type=private&to=10",
                STREAM,
                "Invalid data type for recipients",
            ),
            ("to=[]", DM_GROUP, "Message must have recipients"),
            ("to=[]", STREAM, "Invalid data type for channel ID"),
            ("to=10", DM_GROUP, "Invalid data type for recipients"),
        ] {
            let input = parse(fields, true, Some(1)).unwrap();
            assert_eq!(input.patch_header_error(), None);
            assert_eq!(input.recipient_error(Some(previous)), Some(message));
        }
    }
}
