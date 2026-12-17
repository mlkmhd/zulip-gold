use std::time::SystemTime;

use tokio_postgres::{Error, Transaction};

use super::{
    ScheduledWriteConfig,
    dm_recipient::group_recipient,
    form::Form,
    scheduled_attachments,
    scheduled_body::Body,
    scheduled_messages,
    scheduled_permissions::{self, Decision},
};
use crate::{
    client_defaults::default_read_by_sender,
    draft_text::truncate,
    message_topic::{normalize_channel_topic, validate_topic},
    scheduled_fields::ScheduledJob,
    scheduled_input::{self, ArgumentKind, ScheduledArgument},
};

const STREAM: i16 = 2;
const DM_GROUP: i16 = 3;
const MAX_TOPIC_LENGTH: usize = 60;

#[derive(Clone)]
enum Target {
    Direct(Vec<i32>),
    Channel(i64),
}

enum Destination {
    Direct(Vec<i32>),
    Resolved {
        recipient: i32,
        stream: Option<i64>,
        topic: String,
    },
}

pub(super) struct ScheduledWrite {
    pub id: Option<i64>,
    pub timestamp: Option<i64>,
    target: Option<Target>,
    explicit_type: bool,
    topic: Option<String>,
    read_by_sender: Option<bool>,
    body: Option<Body>,
    config: ScheduledWriteConfig,
}

impl ScheduledWrite {
    pub fn from_form(form: &Form, id: Option<i64>, config: ScheduledWriteConfig) -> Option<Self> {
        if !form
            .ignored_parameters(&[
                "content",
                "to",
                "topic",
                "subject",
                "type",
                "scheduled_delivery_timestamp",
                "client",
                "read_by_sender",
            ])
            .is_empty()
            || (id.is_some()
                && (form.value("read_by_sender").is_some() || form.post_value("client").is_some()))
        {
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
        let kind = form.value("type");
        let explicit_type = kind.is_some();
        if id.is_none() && !explicit_type {
            return None;
        }
        let target = match form.value("to") {
            None if id.is_some() && !explicit_type => None,
            None => return None,
            Some(raw) => Some(
                match (kind, scheduled_input::parse(raw, ArgumentKind::Recipients)?) {
                    (Some("direct" | "private") | None, ScheduledArgument::Recipients(ids))
                        if !ids.is_empty() =>
                    {
                        Target::Direct(
                            ids.into_iter()
                                .map(i32::try_from)
                                .collect::<Result<_, _>>()
                                .ok()?,
                        )
                    }
                    (Some("channel" | "stream") | None, ScheduledArgument::Integer(id))
                        if config.channels && (!explicit_type || topic.is_some()) =>
                    {
                        Target::Channel(id)
                    }
                    _ => return None,
                },
            ),
        };
        let read_by_sender = match form.value("read_by_sender") {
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
        let body = match form.value("content") {
            Some(content) => Some(Body::parse(content, config.max_message_length)?),
            None if id.is_some() && (target.is_some() || topic.is_some()) => None,
            None => return None,
        };
        Some(Self {
            id,
            timestamp,
            target,
            explicit_type,
            topic,
            read_by_sender,
            body,
            config,
        })
    }

    // Before charging quota or publishing activity, decide whether the complete
    // request can be handled here. Hold an edit lock through validation and save.
    pub async fn prepare<'a>(
        &self,
        transaction: Transaction<'a>,
        sender: i32,
        realm: i32,
    ) -> Result<Preparation<'a>, Error> {
        let mut previous_body = None;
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
            let recipient: i32 = job.try_get("recipient_id")?;
            let stream: Option<i64> = job.try_get("stream_id")?;
            let previous_topic: String = job.try_get("subject")?;
            // A topic-only edit bypasses check_message in Django. It neither
            // maps legacy empty-topic aliases nor changes a direct message.
            if target.is_none() && self.body.is_none() {
                let topic = if kind == STREAM {
                    let Some(raw) = topic else {
                        return Ok(Preparation::Delegate);
                    };
                    if validate_topic(&raw).is_err() {
                        return Ok(Preparation::Delegate);
                    }
                    truncate(&raw, MAX_TOPIC_LENGTH, "...").into_owned()
                } else {
                    previous_topic
                };
                return Ok(Preparation::Ready(Prepared {
                    transaction,
                    sender,
                    realm,
                    destination: Destination::Resolved {
                        recipient,
                        stream,
                        topic,
                    },
                }));
            }
            if self.body.is_none() {
                previous_body =
                    Body::parse(job.try_get("content")?, self.config.max_message_length);
            }
            if !self.explicit_type
                && let Some(requested) = &target
                && matches!(requested, Target::Channel(_)) != (kind == STREAM)
            {
                return Ok(Preparation::Delegate);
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
        }
        let Some(body) = self.body.as_ref().or(previous_body.as_ref()) else {
            return Ok(Preparation::Delegate);
        };
        for rule in transaction
            .query(
                "SELECT pattern FROM zulip.zerver_realmfilter WHERE realm_id = $1",
                &[&realm],
            )
            .await?
        {
            if !body.unaffected_by(rule.try_get(0)?) {
                return Ok(Preparation::Delegate);
            }
        }
        let (destination, decision) = match target.expect("creation or locked job supplies target")
        {
            Target::Direct(mut members) => {
                members.push(sender);
                members.sort_unstable();
                members.dedup();
                let decision =
                    scheduled_permissions::check(&transaction, sender, realm, &members).await?;
                (Destination::Direct(members), decision)
            }
            Target::Channel(stream) => {
                let raw = topic.expect("channel has a topic");
                let Ok(normalized) = normalize_channel_topic(&raw, "general chat") else {
                    return Ok(Preparation::Delegate);
                };
                let checked = truncate(normalized, MAX_TOPIC_LENGTH, "...");
                let Some((recipient, decision)) =
                    scheduled_permissions::channel(&transaction, sender, realm, stream, &checked)
                        .await?
                else {
                    return Ok(Preparation::Delegate);
                };
                // Without a recipient change, Django stores the edited topic
                // verbatim after validation and truncation.
                let topic = if self.target.is_some() {
                    checked.into_owned()
                } else {
                    if validate_topic(&raw).is_err() {
                        return Ok(Preparation::Delegate);
                    }
                    truncate(&raw, MAX_TOPIC_LENGTH, "...").into_owned()
                };
                (
                    Destination::Resolved {
                        recipient,
                        stream: Some(stream),
                        topic,
                    },
                    decision,
                )
            }
        };
        match decision {
            Decision::Delegate => return Ok(Preparation::Delegate),
            Decision::Denied(reason) => return Ok(Preparation::Denied(reason)),
            Decision::Allowed => {}
        }
        Ok(Preparation::Ready(Prepared {
            transaction,
            destination,
            sender,
            realm,
        }))
    }
}

// Only Ready owns the transaction and can write. Report rejections to
// the client after normal activity, quota and delivery time validation.
pub(super) enum Preparation<'a> {
    Delegate,
    Missing,
    Delivered,
    NeedsTime,
    Denied(&'static str),
    Ready(Prepared<'a>),
}

pub(super) struct Prepared<'a> {
    transaction: Transaction<'a>,
    destination: Destination,
    sender: i32,
    realm: i32,
}

impl Prepared<'_> {
    pub async fn save(
        self,
        request: &ScheduledWrite,
        client: i32,
        delivery: Option<SystemTime>,
    ) -> Result<Option<(i64, ScheduledJob)>, Error> {
        let tx = self.transaction;
        let (recipient, stream, topic, self_dm) = match self.destination {
            Destination::Direct(members) => {
                let Some(recipient) = group_recipient(&tx, &members).await? else {
                    return Ok(None);
                };
                (recipient, None, "\x07".to_owned(), members.len() == 1)
            }
            Destination::Resolved {
                recipient,
                stream,
                topic,
            } => (recipient, stream, topic, false),
        };
        let id = if let Some(id) = request.id {
            let (content, rendered) = request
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
            let body = request.body.as_ref().expect("creation requires content");
            let read = match request.read_by_sender {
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
            tx.query_one(
                "INSERT INTO zulip.zerver_scheduledmessage
                 (sender_id, recipient_id, realm_id, sending_client_id, subject, content, rendered_content,
                  scheduled_timestamp, request_timestamp, read_by_sender, delivery_type,
                  delivered, failed, has_attachment, stream_id)
                 VALUES ($1, $2, $3, $4, $9, $5, $6, $7, clock_timestamp(), $8, 1, false, false, false, $10)
                 RETURNING id",
                &[&self.sender, &recipient, &self.realm, &client, &body.content, &body.html, &delivery, &read, &topic, &stream],
            ).await?.try_get(0)?
        };
        if let Some(body) = &request.body
            && (request.id.is_some() || !body.uploads.is_empty())
        {
            scheduled_attachments::sync(&tx, id, self.sender, self.realm, &body.uploads).await?;
        }
        let job = scheduled_messages::read_message(&tx, self.sender, id).await?;
        tx.commit().await?;
        Ok(Some((id, job)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(query: &str, channels: bool, id: Option<i64>) -> Option<ScheduledWrite> {
        let form = Form::from_query(Some(query)).ok()?;
        ScheduledWrite::from_form(
            &form,
            id,
            ScheduledWriteConfig {
                max_message_length: 10000,
                channels,
            },
        )
    }

    #[test]
    fn channel_fields_require_the_channel_switch() {
        let post = "type=stream&to=10&subject=News&content=Hello&scheduled_delivery_timestamp=1000";
        assert!(parse(post, false, None).is_none());
        assert!(parse(post, true, None).is_some());
        assert!(parse("topic=Hello", false, Some(1)).is_none());
        assert!(parse("topic=Hello", true, Some(1)).is_some());
        for invalid in [
            "type=stream&to=10",
            "type=channel&to=%5B10%5D&topic=News",
            "type=private&to=10",
            "topic=New&subject=Old",
            "type=channel&topic=Hello",
        ] {
            assert!(parse(invalid, true, Some(1)).is_none(), "{invalid}");
        }
    }
}
