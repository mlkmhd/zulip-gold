use std::sync::LazyLock;

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use tokio_postgres::{Error, Transaction};

use super::{
    ScheduledEmoji, emoji_request::EmojiRequest, form::Form, message_access::VISIBLE_MESSAGE,
};

pub(super) const REACTION_PATH: &str = "/api/v1/messages/{id}/reactions";
pub(super) const SESSION_REACTION_PATH: &str = "/json/messages/{id}/reactions";
pub(super) const SUBMESSAGE_PATH: &str = "/api/v1/submessage";
pub(super) const SESSION_SUBMESSAGE_PATH: &str = "/json/submessage";

const LOCK_MESSAGE: &str = "
    SELECT m.sender_id, m.recipient_id, m.is_channel_message,
           m.rendered_content IS NOT NULL AND COALESCE(m.rendered_content_version >= 1, false) AS current_render,
           actor.long_term_idle,
           EXISTS(
               SELECT 1 FROM zulip.zerver_usermessage
               WHERE user_profile_id = actor.id AND message_id = m.id
           ) AS has_receipt,
           m.is_channel_message AND NOT actor.is_bot
                AND (actor.automatically_follow_topics_policy = 1 OR actor.automatically_unmute_topics_in_muted_streams_policy = 1)
                AND EXISTS (
                    SELECT 1 FROM zulip.zerver_subscription AS own
                    WHERE own.user_profile_id = actor.id AND own.recipient_id = m.recipient_id AND own.active
                ) AS changes_topic_visibility,
           realm.enable_reaction_notifications AND m.sender_id <> actor.id
             AND NOT actor.is_bot AND NOT sender.is_bot AND sender.is_active AS notify_sender,
           sender.enable_offline_push_notifications OR sender.enable_online_push_notifications AS sender_push
    FROM visible
    JOIN zulip.zerver_message AS m ON m.id = visible.id
    JOIN zulip.zerver_userprofile AS actor ON actor.id = visible.viewer_id
    JOIN zulip.zerver_userprofile AS sender ON sender.id = m.sender_id
    JOIN zulip.zerver_realm AS realm ON realm.id = actor.realm_id
    JOIN zulip.zerver_recipient AS recipient ON recipient.id = m.recipient_id
    LEFT JOIN zulip.zerver_stream AS s ON recipient.type = 2 AND s.id = recipient.type_id
    WHERE m.realm_id = actor.realm_id AND s.deactivated IS DISTINCT FROM true
      AND ((recipient.type = 2) = m.is_channel_message)
    FOR UPDATE OF m
";

pub(super) enum Target {
    Reaction { message: i32, add: bool },
    Submessage,
}

struct EmojiChange {
    name: Option<String>,
    code: Option<String>,
    kind: Option<String>,
    add: bool,
}

enum Interaction {
    Reaction(EmojiChange),
    Submessage { kind: String, content: String },
}

pub(super) struct Change {
    input: Interaction,
    pub message: i32,
}

enum Resolved {
    Reaction {
        name: String,
        code: String,
        kind: String,
        add: bool,
    },
    Submessage {
        kind: String,
        content: String,
    },
}

pub(super) struct Prepared<'a> {
    transaction: Transaction<'a>,
    input: Resolved,
    message: i32,
    user: i32,
    sender: i32,
    notify_sender: bool,
    sender_push: bool,
    has_receipt: bool,
    recipient: i32,
    channel: bool,
}

pub(super) struct Effects {
    pub event: Value,
    pub recipients: Vec<i32>,
    pub notifying_sender: Option<i32>,
    pub push: Option<(i32, i64)>,
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let location = if browser {
        "@zulip_django_message_interaction_web"
    } else {
        "@zulip_django_message_interaction_api"
    };
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", location)],
    )
        .into_response()
}

impl Change {
    pub fn from_form(form: &Form, target: Target) -> Option<Self> {
        if form.post_value("method").is_some() {
            return None;
        }
        let (message, input) = match target {
            Target::Reaction { message, add } => {
                let name = form.value("emoji_name");
                let code = form.value("emoji_code");
                let kind = form.value("reaction_type");
                if (name.is_none() && (add || code.is_none()))
                    || [name, code, kind]
                        .into_iter()
                        .flatten()
                        .any(|text| text.contains('\0'))
                {
                    return None;
                }
                (
                    message,
                    Interaction::Reaction(EmojiChange {
                        name: name.map(str::to_owned),
                        code: code.map(str::to_owned),
                        kind: kind.map(str::to_owned),
                        add,
                    }),
                )
            }
            Target::Submessage => {
                let message = serde_json::from_str::<i32>(form.value("message_id")?).ok()?;
                let kind = form.value("msg_type")?;
                let content = form.value("content")?;
                if kind.contains('\0') || serde_json::from_str::<Value>(content).is_err() {
                    return None;
                }
                (
                    message,
                    Interaction::Submessage {
                        kind: kind.to_owned(),
                        content: content.to_owned(),
                    },
                )
            }
        };
        Some(Self { input, message })
    }

    pub fn is_post(&self) -> bool {
        !matches!(
            self.input,
            Interaction::Reaction(EmojiChange { add: false, .. })
        )
    }

    pub fn activity_name(&self) -> &'static str {
        match self.input {
            Interaction::Reaction(EmojiChange { add: true, .. }) => "add_reaction",
            Interaction::Reaction(EmojiChange { add: false, .. }) => "remove_reaction",
            Interaction::Submessage { .. } => "process_submessage",
        }
    }

    pub fn fields(&self) -> &'static [&'static str] {
        match self.input {
            Interaction::Reaction(_) => &["client", "emoji_name", "emoji_code", "reaction_type"],
            Interaction::Submessage { .. } => &["client", "message_id", "msg_type", "content"],
        }
    }

    pub async fn prepare<'a>(
        &self,
        transaction: Transaction<'a>,
        actor: i32,
        realm: i32,
        catalog: Option<&ScheduledEmoji>,
        push_configured: bool,
    ) -> Result<Option<Prepared<'a>>, Error> {
        static SQL: LazyLock<String> = LazyLock::new(|| format!("{VISIBLE_MESSAGE}{LOCK_MESSAGE}"));
        let Some(row) = transaction
            .query_opt(SQL.as_str(), &[&actor, &realm, &i64::from(self.message)])
            .await?
        else {
            return Ok(None);
        };
        let sender: i32 = row.try_get("sender_id")?;
        let notify_sender: bool = row.try_get("notify_sender")?;
        let push: bool = row.try_get("sender_push")?;
        if row.try_get::<_, bool>("long_term_idle")? {
            return Ok(None);
        }
        let input = match &self.input {
            Interaction::Reaction(reaction) => {
                if !row.try_get::<_, bool>("current_render")?
                    || (reaction.add
                        && (row.try_get::<_, bool>("changes_topic_visibility")?
                            || (notify_sender && push && !push_configured)))
                {
                    return Ok(None);
                }
                let Some(reaction) = reaction
                    .resolve(&transaction, self.message, actor, realm, catalog)
                    .await?
                else {
                    return Ok(None);
                };
                reaction
            }
            Interaction::Submessage { kind, content } => {
                if row.try_get::<_, bool>("changes_topic_visibility")?
                    || !can_add_submessage(&transaction, self.message, sender, actor).await?
                {
                    return Ok(None);
                }
                Resolved::Submessage {
                    kind: kind.clone(),
                    content: content.clone(),
                }
            }
        };
        Ok(Some(Prepared {
            transaction,
            input,
            message: self.message,
            user: actor,
            sender,
            notify_sender,
            sender_push: push,
            has_receipt: row.try_get("has_receipt")?,
            recipient: row.try_get("recipient_id")?,
            channel: row.try_get("is_channel_message")?,
        }))
    }
}

impl EmojiChange {
    async fn resolve(
        &self,
        tx: &Transaction<'_>,
        message: i32,
        actor: i32,
        realm: i32,
        catalog: Option<&ScheduledEmoji>,
    ) -> Result<Option<Resolved>, Error> {
        let name = self.name.as_deref();
        let code = self.code.as_deref();
        let kind = self.kind.as_deref();
        let add = self.add;
        let default = if code.is_none() || (add && kind.is_none()) {
            let (Some(name), Some(catalog)) = (name, catalog) else {
                return Ok(None);
            };
            let Ok(value) = EmojiRequest::defaults(tx, realm, catalog, name).await? else {
                return Ok(None);
            };
            Some(value)
        } else {
            None
        };
        let code = code
            .or_else(|| default.as_ref().map(|(code, _)| code.as_str()))
            .expect("emoji code supplied or resolved");
        let kind = kind.unwrap_or_else(|| {
            if add {
                default.as_ref().expect("reaction kind resolved").1
            } else {
                "unicode_emoji"
            }
        });
        let matching = tx
            .query(
                "SELECT emoji_name, user_profile_id FROM zulip.zerver_reaction
             WHERE message_id = $1 AND emoji_code = $2 AND reaction_type = $3 ORDER BY id",
                &[&message, &code, &kind],
            )
            .await?;
        let mut existing_name = None;
        for row in &matching {
            if row.try_get::<_, i32>("user_profile_id")? == actor {
                return if add {
                    Ok(None)
                } else {
                    Ok(Some(Resolved::Reaction {
                        name: row.try_get("emoji_name")?,
                        code: code.to_owned(),
                        kind: kind.to_owned(),
                        add,
                    }))
                };
            }
            if existing_name.is_none() {
                existing_name = Some(row.try_get("emoji_name")?);
            }
        }
        if !add {
            return Ok(None);
        }
        // A vote takes the name from the first reaction, including emoji
        // deactivated since the earlier vote.
        let name = if let Some(name) = existing_name {
            name
        } else {
            let (Some(name), Some(catalog)) = (name, catalog) else {
                return Ok(None);
            };
            let request = EmojiRequest {
                name,
                code: Some(code),
                reaction_type: Some(kind),
            };
            if request.resolve(tx, realm, catalog).await?.is_err() {
                return Ok(None);
            }
            name
        };
        Ok(Some(Resolved::Reaction {
            name: name.to_owned(),
            code: code.to_owned(),
            kind: kind.to_owned(),
            add,
        }))
    }
}

async fn can_add_submessage(
    tx: &Transaction<'_>,
    message: i32,
    sender: i32,
    actor: i32,
) -> Result<bool, Error> {
    let row = tx.query_one(
        "SELECT EXISTS(SELECT 1 FROM zulip.zerver_submessage WHERE message_id = $1 AND sender_id = $2),
         (SELECT content FROM zulip.zerver_submessage WHERE message_id = $1 AND msg_type = 'widget'
          ORDER BY id LIMIT 1)",
        &[&message, &sender],
    ).await?;
    if sender != actor && !row.try_get::<_, bool>(0)? {
        return Ok(false);
    }
    let widget: Option<&str> = row.try_get(1)?;
    let value = widget.and_then(|content| serde_json::from_str::<Value>(content).ok());
    let kind = value
        .as_ref()
        .and_then(|value| value.get("widget_type"))
        .and_then(Value::as_str);
    Ok(!matches!(kind, Some("poll" | "todo")))
}

impl Prepared<'_> {
    pub async fn apply(&self) -> Result<Effects, Error> {
        let transaction = &self.transaction;
        let mut push = None;
        let mut notify = false;
        let event = match &self.input {
            Resolved::Reaction {
                name,
                code,
                kind,
                add,
            } => {
                if *add {
                    if !self.has_receipt {
                        transaction.execute(
                            "INSERT INTO zulip.zerver_usermessage (user_profile_id, message_id, flags)
                             VALUES ($1, $2, 1025) ON CONFLICT (user_profile_id, message_id) DO NOTHING",
                            &[&self.user, &self.message],
                        ).await?;
                    }
                    let id = transaction.query_one(
                        "INSERT INTO zulip.zerver_reaction (user_profile_id, message_id, emoji_name, emoji_code, reaction_type)
                         VALUES ($1, $2, $3, $4, $5) RETURNING id",
                        &[&self.user, &self.message, &name, &code, &kind],
                    ).await?.try_get(0)?;
                    notify = self.notify_sender;
                    if notify && self.sender_push {
                        push = Some((self.sender, id));
                    }
                } else {
                    transaction.execute(
                        "DELETE FROM zulip.zerver_reaction
                         WHERE user_profile_id = $1 AND message_id = $2 AND emoji_code = $3 AND reaction_type = $4",
                        &[&self.user, &self.message, &code, &kind],
                    ).await?;
                }
                json!({
                    "type": "reaction", "op": if *add { "add" } else { "remove" },
                    "message_id": self.message, "user_id": self.user, "emoji_name": name,
                    "emoji_code": code, "reaction_type": kind,
                })
            }
            Resolved::Submessage { kind, content } => {
                let id: i64 = transaction.query_one(
                    "INSERT INTO zulip.zerver_submessage (message_id, sender_id, msg_type, content)
                     VALUES ($1, $2, $3, $4) RETURNING id",
                    &[&self.message, &self.user, &kind, &content],
                ).await?.try_get(0)?;
                json!({
                    "type": "submessage", "message_id": self.message, "sender_id": self.user,
                    "submessage_id": id, "msg_type": kind, "content": content,
                })
            }
        };
        let mut recipients = self.viewers().await?;
        let notifying_sender = if notify && recipients.contains(&self.sender) {
            recipients.retain(|id| *id != self.sender);
            Some(self.sender)
        } else {
            None
        };
        Ok(Effects {
            event,
            recipients,
            notifying_sender,
            push,
        })
    }

    async fn viewers(&self) -> Result<Vec<i32>, Error> {
        self.transaction.query(
            "WITH received AS (
                SELECT own.user_profile_id AS id, viewer.role FROM zulip.zerver_usermessage AS own
                JOIN zulip.zerver_userprofile AS viewer ON viewer.id = own.user_profile_id
                WHERE own.message_id = $1 AND NOT viewer.long_term_idle
             ), channel AS (
                SELECT invite_only, history_public_to_subscribers FROM zulip.zerver_stream
                WHERE $3 AND recipient_id = $2
             )
             SELECT id FROM received WHERE NOT $3
             UNION
             SELECT sub.user_profile_id FROM zulip.zerver_subscription AS sub
             JOIN zulip.zerver_userprofile AS viewer ON viewer.id = sub.user_profile_id
             CROSS JOIN channel
             WHERE sub.recipient_id = $2 AND sub.active AND sub.is_user_active AND NOT viewer.long_term_idle
               AND (channel.history_public_to_subscribers OR viewer.id IN (SELECT id FROM received))
             UNION
             SELECT id FROM received CROSS JOIN channel
             WHERE channel.history_public_to_subscribers AND NOT channel.invite_only AND role <> 600
             ORDER BY 1",
            &[&self.message, &self.recipient, &self.channel],
        ).await?.iter().map(|row| row.try_get(0)).collect()
    }

    pub async fn commit(self) -> Result<(), Error> {
        self.transaction.commit().await
    }
}
