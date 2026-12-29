use serde::Serialize;
use serde_json::{Value, json};
use tokio_postgres::{Error, Row, Transaction};

use super::{native_website_previews, scheduled_body::Body, scheduled_recipients::set_order};
use crate::{
    markdown_topic_links::Payload,
    widget_text::{WidgetShorthand, parse_shorthand},
};

type EncodeError = Box<dyn std::error::Error + Send + Sync>;

pub(super) async fn write_receipts(
    tx: &Transaction<'_>,
    message: i32,
    members: &[i32],
    read_users: &[i32],
    alert_users: &[i32],
    private: bool,
) -> Result<(), Error> {
    let order: Vec<_> = set_order(members).collect();
    tx.execute(
        "INSERT INTO zulip.zerver_usermessage(user_profile_id,message_id,flags)
         SELECT uid, $2, $4::integer + (uid = ANY($3::integer[]))::integer
                            + 512 * (uid = ANY($5::integer[]))::integer
         FROM unnest($1::integer[]) uid",
        &[
            &order,
            &message,
            &read_users,
            &(2048 * i32::from(private)),
            &alert_users,
        ],
    )
    .await?;
    Ok(())
}

pub(super) struct MessageWrite<'a> {
    pub sender: i32,
    pub sender_realm: i32,
    pub realm: i32,
    pub recipient: i32,
    pub body: &'a Body,
    pub has_attachment: bool,
    pub widget: Option<&'a Widget>,
    pub client: i32,
    pub client_name: &'a str,
}

impl<'a> MessageWrite<'a> {
    pub async fn direct(self, tx: &Transaction<'_>) -> Result<CachedMessage<'a>, Error> {
        self.insert(tx, "\x07", None).await
    }

    pub async fn channel(
        self,
        tx: &Transaction<'_>,
        topic: &'a str,
        links: Vec<Payload>,
    ) -> Result<CachedMessage<'a>, Error> {
        self.insert(tx, topic, Some(links)).await
    }

    async fn insert(
        self,
        tx: &Transaction<'_>,
        topic: &'a str,
        links: Option<Vec<Payload>>,
    ) -> Result<CachedMessage<'a>, Error> {
        let channel = links.is_some();
        let message = tx
            .query_one(
                "INSERT INTO zulip.zerver_message
             (sender_id, recipient_id, realm_id, type, subject, content, rendered_content,
              rendered_content_version, date_sent, sending_client_id,
              has_attachment, has_image, has_link, is_channel_message)
             VALUES ($1,$2,$3,1,$8,$4,$5,1,clock_timestamp(),$6,$10,$11,$7,$9)
             RETURNING id, floor(extract(epoch from date_sent))::bigint,
                       (SELECT type_id FROM zulip.zerver_recipient WHERE id = $2)",
                &[
                    &self.sender,
                    &self.recipient,
                    &self.realm,
                    &self.body.content,
                    &self.body.html,
                    &self.client,
                    &self.body.html.contains("<a "),
                    &topic,
                    &channel,
                    &self.has_attachment,
                    &self.body.html.contains("<img "),
                ],
            )
            .await?;
        let id = message.try_get(0)?;
        let website_preview_generation =
            native_website_previews::enqueue(tx, id, self.body).await?;
        let shorthand;
        let widget = match self.widget {
            Some(widget) => Some(widget),
            None => {
                shorthand = Widget::from_content(&self.body.content);
                shorthand.as_ref()
            }
        };
        let submessages = if let Some(widget) = widget {
            vec![widget.save(tx, id, self.sender).await?]
        } else {
            Vec::new()
        };
        Ok(CachedMessage {
            id,
            website_preview_generation,
            sender_id: self.sender,
            content: &self.body.content,
            recipient_type_id: message.try_get(2)?,
            recipient_type: if channel { 2 } else { 3 },
            recipient_id: self.recipient,
            timestamp: message.try_get(1)?,
            client: self.client_name,
            subject: if channel { topic } else { "" },
            sender_realm_id: self.sender_realm,
            topic_links: links.unwrap_or_default(),
            rendered_content: &self.body.html,
            is_me_message: self.body.content.starts_with("/me "),
            reactions: [],
            submessages,
        })
    }
}

#[derive(Serialize)]
pub(super) struct Widget {
    widget_type: &'static str,
    extra_data: Value,
}

#[derive(Serialize)]
struct WidgetRow {
    id: i64,
    message_id: i32,
    sender_id: i32,
    msg_type: &'static str,
    content: String,
}

impl Widget {
    pub(super) fn choices(value: &Value) -> Option<Self> {
        if value.get("widget_type")?.as_str()? != "zform" {
            return None;
        }
        let extra_data = value.get("extra_data")?;
        if extra_data.get("type")?.as_str()? != "choices" {
            return None;
        }
        extra_data.get("heading")?.as_str()?;
        let choices = extra_data.get("choices")?.as_array()?;
        if !choices.iter().all(|choice| {
            ["short_name", "long_name", "reply"]
                .into_iter()
                .all(|field| choice.get(field).is_some_and(Value::is_string))
        }) {
            return None;
        }
        Some(Self {
            widget_type: "zform",
            extra_data: extra_data.clone(),
        })
    }

    fn from_content(content: &str) -> Option<Self> {
        let (widget_type, extra_data) = match parse_shorthand(content) {
            WidgetShorthand::NotWidget => return None,
            WidgetShorthand::Poll((question, options)) => {
                ("poll", json!({ "question": question, "options": options }))
            }
            WidgetShorthand::Todo((title, tasks)) => (
                "todo",
                json!({
                    "task_list_title": title,
                    "tasks": tasks.into_iter().map(|(task, desc)| json!({ "task": task, "desc": desc })).collect::<Vec<_>>(),
                }),
            ),
        };
        Some(Self {
            widget_type,
            extra_data,
        })
    }

    async fn save(
        &self,
        tx: &Transaction<'_>,
        message: i32,
        sender: i32,
    ) -> Result<WidgetRow, Error> {
        let content = serde_json::to_string(self).expect("widget data serializes");
        let id = tx
            .query_one(
                "INSERT INTO zulip.zerver_submessage (message_id, sender_id, msg_type, content)
             VALUES ($1, $2, 'widget', $3) RETURNING id",
                &[&message, &sender, &content],
            )
            .await?
            .try_get(0)?;
        Ok(WidgetRow {
            id,
            message_id: message,
            sender_id: sender,
            msg_type: "widget",
            content,
        })
    }
}

// MessageDict's encoded cache uses insertion order. Hydrate only the event
// with current profile information, never the shared cached bytes.
#[derive(Serialize)]
pub(super) struct CachedMessage<'a> {
    pub id: i32,
    #[serde(skip)]
    pub website_preview_generation: Option<i64>,
    sender_id: i32,
    content: &'a str,
    recipient_type_id: i32,
    recipient_type: i16,
    recipient_id: i32,
    timestamp: i64,
    client: &'a str,
    subject: &'a str,
    sender_realm_id: i32,
    topic_links: Vec<Payload>,
    rendered_content: &'a str,
    is_me_message: bool,
    reactions: [(); 0],
    submessages: Vec<WidgetRow>,
}

impl CachedMessage<'_> {
    fn hydrate_sender(&self, sender: &Row) -> Result<Value, EncodeError> {
        let mut message = serde_json::to_value(self)?;
        for column in ["full_name", "email", "delivery_email", "avatar_source"] {
            message[format!("sender_{column}")] = json!(sender.try_get::<_, &str>(column)?);
        }
        message["sender_realm_str"] = json!(sender.try_get::<_, &str>("string_id")?);
        message["sender_avatar_version"] = json!(sender.try_get::<_, i16>("avatar_version")?);
        message["sender_email_address_visibility"] =
            json!(sender.try_get::<_, i16>("email_address_visibility")?);
        message["sender_is_mirror_dummy"] = json!(sender.try_get::<_, bool>("is_mirror_dummy")?);
        Ok(message)
    }

    pub fn wide_direct(&self, sender: &Row, recipients: &[Row]) -> Result<Value, EncodeError> {
        let mut message = self.hydrate_sender(sender)?;
        message["type"] = json!("private");
        message["display_recipient"] = Value::Array(recipients.iter().map(|u| json!({
            "id":u.get::<_,i32>("id"), "email":u.get::<_, &str>("email"),
            "full_name":u.get::<_, &str>("full_name"), "is_mirror_dummy":u.get::<_,bool>("is_mirror_dummy"),
        })).collect());
        Ok(message)
    }
}

impl CachedMessage<'_> {
    pub fn wide_channel(&self, sender: &Row, name: &str) -> Result<Value, EncodeError> {
        let mut message = self.hydrate_sender(sender)?;
        message["type"] = json!("stream");
        message["display_recipient"] = json!(name);
        message["stream_id"] = json!(self.recipient_type_id);
        Ok(message)
    }
}
