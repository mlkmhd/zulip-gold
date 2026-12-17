use serde::Serialize;
use serde_json::{Value, json};
use tokio_postgres::{Error, Row, Transaction};

use super::{scheduled_body::Body, scheduled_recipients::set_order};

type EncodeError = Box<dyn std::error::Error + Send + Sync>;

pub(super) async fn write_receipts(
    tx: &Transaction<'_>,
    message: i32,
    members: &[i32],
    read_users: &[i32],
) -> Result<(), Error> {
    let order: Vec<_> = set_order(members).collect();
    tx.execute(
        "INSERT INTO zulip.zerver_usermessage(user_profile_id,message_id,flags)
         SELECT uid, $2, 2048 + (uid = ANY($3::integer[]))::integer
         FROM unnest($1::integer[]) uid",
        &[&order, &message, &read_users],
    )
    .await?;
    Ok(())
}

pub(super) struct DirectSend<'a> {
    pub sender: i32,
    pub sender_realm: i32,
    pub realm: i32,
    pub recipient: i32,
    pub body: &'a Body,
    pub client: i32,
    pub client_name: &'a str,
}

impl<'a> DirectSend<'a> {
    pub async fn insert(self, tx: &Transaction<'_>) -> Result<CachedMessage<'a>, Error> {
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
                    &self.sender,
                    &self.recipient,
                    &self.realm,
                    &self.body.content,
                    &self.body.html,
                    &self.client,
                    &self.body.html.contains("<a "),
                ],
            )
            .await?;
        Ok(CachedMessage {
            id: message.try_get(0)?,
            sender_id: self.sender,
            content: &self.body.content,
            recipient_type_id: message.try_get(2)?,
            recipient_type: 3,
            recipient_id: self.recipient,
            timestamp: message.try_get(1)?,
            client: self.client_name,
            subject: "",
            sender_realm_id: self.sender_realm,
            topic_links: [],
            rendered_content: &self.body.html,
            is_me_message: self.body.content.starts_with("/me "),
            reactions: [],
            submessages: [],
        })
    }
}

// MessageDict's encoded cache uses insertion order. Hydrate only the event
// with current profile information, never the shared cached bytes.
#[derive(Serialize)]
pub(super) struct CachedMessage<'a> {
    pub id: i32,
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

impl CachedMessage<'_> {
    pub fn wide(&self, sender: &Row, recipients: &[Row]) -> Result<Value, EncodeError> {
        let mut message = serde_json::to_value(self)?;
        for column in ["full_name", "email", "delivery_email", "avatar_source"] {
            message[format!("sender_{column}")] = json!(sender.try_get::<_, &str>(column)?);
        }
        message["sender_realm_str"] = json!(sender.try_get::<_, &str>("string_id")?);
        message["sender_avatar_version"] = json!(sender.try_get::<_, i16>("avatar_version")?);
        message["sender_email_address_visibility"] =
            json!(sender.try_get::<_, i16>("email_address_visibility")?);
        message["sender_is_mirror_dummy"] = json!(sender.try_get::<_, bool>("is_mirror_dummy")?);
        message["type"] = json!("private");
        message["display_recipient"] = Value::Array(recipients.iter().map(|u| json!({
            "id":u.get::<_,i32>("id"), "email":u.get::<_, &str>("email"),
            "full_name":u.get::<_, &str>("full_name"), "is_mirror_dummy":u.get::<_,bool>("is_mirror_dummy"),
        })).collect());
        Ok(message)
    }
}
