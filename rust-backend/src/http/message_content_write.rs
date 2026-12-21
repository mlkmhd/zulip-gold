use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio_postgres::{Error, Row, Transaction};

use crate::draft_text::{BodyError, normalize_body};

use super::{
    ScheduledWriteConfig,
    activity::ActivityPublisher,
    form::Form,
    message_alert_words,
    message_send::{self, MessageSendCache},
    read_message::display_flags,
    scheduled_body::Body,
    scheduled_recipients::set_order,
};

pub(super) const FIELDS: &[&str] = &[
    "client",
    "content",
    "prev_content_sha256",
    "propagate_mode",
    "send_notification_to_new_thread",
    "send_notification_to_old_thread",
];
const MENTION_FLAGS: i64 = 120;
const ALERT_FLAG: i64 = 512;
const EDIT_BUFFER_SECONDS: i32 = 20;

pub(super) struct Change {
    id: i32,
    content: String,
    previous_hash: Option<String>,
}

pub(super) struct Prepared<'a> {
    transaction: Transaction<'a>,
    id: i32,
    actor: i32,
    realm: i32,
    body: Body,
    previous_content: String,
    previous_html: String,
    profiles: Vec<Row>,
    members: Vec<i32>,
    receipts: Vec<(i32, i64)>,
    alerts: Vec<i32>,
    idle: Vec<i32>,
    muted: Vec<i32>,
}

impl Change {
    pub fn from_form(id: i32, form: &Form, limit: usize) -> Option<Self> {
        if ["topic", "subject", "stream_id", "method"]
            .iter()
            .any(|field| form.value(field).is_some())
            || form
                .value("propagate_mode")
                .is_some_and(|mode| mode != "change_one")
        {
            return None;
        }
        form.json_bool("send_notification_to_new_thread").ok()?;
        form.json_bool("send_notification_to_old_thread").ok()?;
        let content = match normalize_body(form.value("content")?, limit) {
            Ok(content) => content.into_owned(),
            Err(BodyError::Empty) => "(deleted)".to_owned(),
            Err(BodyError::NullByte) => return None,
        };
        if content.contains(['@', '\x02', '\x03']) {
            return None;
        }
        Some(Self {
            id,
            content,
            previous_hash: form.value("prev_content_sha256").map(str::to_owned),
        })
    }

    pub async fn prepare<'a>(
        &self,
        transaction: Transaction<'a>,
        config: &ScheduledWriteConfig,
        actor: i32,
        realm: i32,
    ) -> Result<Option<Prepared<'a>>, Error> {
        let Some(threshold) = config
            .send_cache
            .as_ref()
            .and_then(|cache| cache.offline_threshold_secs)
        else {
            return Ok(None);
        };
        let Some(origin) = config.realm_urls.get(&realm) else {
            return Ok(None);
        };
        let Some(row) = transaction.query_opt(
            "SELECT m.recipient_id, m.content, m.rendered_content
               FROM zulip.zerver_message AS m
               JOIN zulip.zerver_realm AS r ON r.id=m.realm_id
               JOIN zulip.zerver_recipient AS recipient ON recipient.id=m.recipient_id
               WHERE m.id=$1 AND m.realm_id=$2 AND m.sender_id=$3 AND recipient.type=3
                 AND r.allow_message_editing AND NOT r.deactivated
                 AND (r.message_content_edit_limit_seconds IS NULL OR statement_timestamp() <=
                      m.date_sent + (r.message_content_edit_limit_seconds + $4::integer) * interval '1 second')
                 AND NOT m.is_channel_message AND NOT m.has_attachment AND NOT m.has_image AND NOT m.has_link
                 AND NOT EXISTS(SELECT 1 FROM zulip.zerver_submessage w WHERE w.message_id=m.id)
               FOR UPDATE OF m",
            &[&self.id, &realm, &actor, &EDIT_BUFFER_SECONDS],
        ).await? else {
            return Ok(None);
        };
        let previous_content: String = row.try_get("content")?;
        if let Some(hash) = &self.previous_hash {
            let digits = b"0123456789abcdef";
            let digest = Sha256::digest(previous_content.as_bytes());
            let encoded = digest.iter().flat_map(|&byte| {
                [
                    digits[usize::from(byte >> 4)],
                    digits[usize::from(byte & 15)],
                ]
            });
            if !encoded.eq(hash.bytes()) {
                return Ok(None);
            }
        }
        let Some(previous_html) = row.try_get::<_, Option<String>>("rendered_content")? else {
            return Ok(None);
        };
        let recipient: i32 = row.try_get("recipient_id")?;
        let profiles = transaction.query(
            "SELECT u.id, u.realm_id, u.is_active, u.is_bot, u.role,
                    u.enable_online_push_notifications AS online,
                    u.enable_offline_email_notifications AS email_notify,
                    u.enable_offline_push_notifications AS push,
                    (EXISTS (SELECT 1 FROM zulip.zerver_device WHERE user_id = u.id AND push_token_id IS NOT NULL)
                     OR EXISTS (SELECT 1 FROM zulip.zerver_pushdevicetoken WHERE user_id = u.id)) AS device
             FROM zulip.zerver_subscription AS s JOIN zulip.zerver_userprofile AS u ON u.id=s.user_profile_id
             WHERE s.recipient_id=$1 ORDER BY u.id",
            &[&recipient],
        ).await?;
        let mut members = Vec::new();
        for profile in &profiles {
            if profile.try_get::<_, i32>("realm_id")? != realm
                || !profile.try_get::<_, bool>("is_active")?
                || profile.try_get::<_, bool>("is_bot")?
                || profile.try_get::<_, i16>("role")? == 600
            {
                return Ok(None);
            }
            members.push(profile.try_get("id")?);
        }
        if !members.contains(&actor) {
            return Ok(None);
        }
        let receipts: Vec<(i32, i64)> = transaction.query(
            "SELECT user_profile_id, flags FROM zulip.zerver_usermessage WHERE message_id=$1 ORDER BY id FOR UPDATE",
            &[&self.id],
        ).await?.iter().map(|row| Ok((row.try_get(0)?, row.try_get(1)?))).collect::<Result<_, Error>>()?;
        if receipts.len() != members.len()
            || receipts
                .iter()
                .any(|(id, flags)| !members.contains(id) || flags & MENTION_FLAGS != 0)
        {
            return Ok(None);
        }
        let Some(body) =
            message_send::render_body(&transaction, config, realm, actor, &self.content, origin)
                .await?
                .filter(|body| {
                    body.uploads.is_empty()
                        && !body.html.contains("<img ")
                        && !body.html.contains("<a ")
                })
        else {
            return Ok(None);
        };
        let Some(alerts) =
            message_alert_words::matching_recipients(&transaction, &members, &self.content).await?
        else {
            return Ok(None);
        };
        let idle = message_send::presence_idle(&transaction, &members, threshold).await?;
        let muted: Vec<i32> = transaction
            .query(
                "SELECT user_profile_id FROM zulip.zerver_muteduser WHERE muted_user_id=$1",
                &[&actor],
            )
            .await?
            .iter()
            .map(|row| row.try_get(0))
            .collect::<Result<_, Error>>()?;
        Ok(Some(Prepared {
            transaction,
            id: self.id,
            actor,
            realm,
            body,
            previous_content,
            previous_html,
            profiles,
            members,
            receipts,
            alerts,
            idle,
            muted,
        }))
    }
}

impl Prepared<'_> {
    pub async fn apply(
        self,
        cache: &MessageSendCache,
        activity: &ActivityPublisher,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let queues = activity
            .notification_queues(self.realm, &self.members)
            .await
            .ok_or("missing message edit notification queues")?;
        let stamp: i64 = self.transaction.query_one(
            "WITH edited AS (SELECT clock_timestamp() AS ts)
             UPDATE zulip.zerver_message AS m
                SET content=$2, rendered_content=$3, rendered_content_version=1, last_edit_time=edited.ts,
                    edit_history=(jsonb_build_array(jsonb_build_object(
                        'user_id',$4::integer, 'timestamp', trunc(extract(epoch FROM edited.ts))::bigint,
                        'prev_content',m.content, 'prev_rendered_content',m.rendered_content,
                        'prev_rendered_content_version',m.rendered_content_version))
                        || COALESCE(m.edit_history,'[]')::jsonb)::text,
                    has_attachment=false, has_image=false, has_link=false
               FROM edited WHERE id=$1 RETURNING trunc(extract(epoch FROM last_edit_time))::bigint",
            &[&self.id, &self.body.content, &self.body.html, &self.actor],
        ).await?.try_get(0)?;
        self.transaction.execute(
            "UPDATE zulip.zerver_usermessage
                SET flags = (flags & ~$3::bigint) | CASE WHEN user_profile_id=ANY($2) THEN $3 ELSE 0 END
              WHERE message_id=$1 AND ((flags & $3::bigint) <> 0) <> (user_profile_id=ANY($2))",
            &[&self.id, &self.alerts, &ALERT_FLAG],
        ).await?;
        let users: Vec<(i32, Value)> = self
            .receipts
            .iter()
            .map(|&(id, prior)| {
                let flags = (prior & !ALERT_FLAG)
                    | if self.alerts.contains(&id) {
                        ALERT_FLAG
                    } else {
                        0
                    };
                (id, json!({"id":id,"flags":display_flags(Some(flags))}))
            })
            .collect();
        let selected = |field: &str, value: bool| -> Result<Vec<i32>, Error> {
            let mut ids = Vec::new();
            for (&member, profile) in self.members.iter().zip(&self.profiles) {
                if profile.try_get::<_, bool>(field)? == value {
                    ids.push(member);
                }
            }
            Ok(set_order(&ids).collect())
        };
        let event = json!({
            "type":"update_message", "user_id":self.actor, "edit_timestamp":stamp,
            "message_id":self.id, "message_ids":[self.id], "rendering_only":false,
            "orig_content":self.previous_content, "orig_rendered_content":self.previous_html,
            "content":self.body.content, "rendered_content":self.body.html,
            "is_me_message":self.body.content.starts_with("/me "), "prior_mention_user_ids":[],
            "online_push_user_ids":selected("online", true)?,
            "dm_mention_push_disabled_user_ids":selected("push", false)?,
            "dm_mention_email_disabled_user_ids":selected("email_notify", false)?,
            "stream_push_user_ids":[], "stream_email_user_ids":[], "followed_topic_push_user_ids":[],
            "followed_topic_email_user_ids":[], "muted_sender_user_ids":set_order(&self.muted).collect::<Vec<_>>(),
            "presence_idle_user_ids":self.idle, "all_bot_user_ids":[],
            "push_device_registered_user_ids":selected("device", true)?,
            "stream_wildcard_mention_user_ids":[], "stream_wildcard_mention_in_followed_topic_user_ids":[],
            "topic_wildcard_mention_user_ids":[], "topic_wildcard_mention_in_followed_topic_user_ids":[],
        });
        self.transaction.commit().await?;
        cache.invalidate(self.id).await?;
        for (queue, members) in queues {
            let audience: Vec<_> = users
                .iter()
                .filter(|(id, _)| members.contains(id))
                .map(|(_, user)| user)
                .collect();
            activity
                .publish(queue, json!({"event":event,"users":audience}))
                .await?;
        }
        Ok(())
    }
}
