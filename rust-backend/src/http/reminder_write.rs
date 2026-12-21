use std::sync::LazyLock;

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use tokio_postgres::{Error, Transaction};

use super::{
    ScheduledWriteConfig,
    form::Form,
    locale::Locales,
    message_access::VISIBLE_MESSAGE,
    scheduled_messages,
    scheduled_write::{Preparation, ScheduledWrite},
};
use crate::{
    draft_text::trim_message_body,
    reminder_context::{
        channel_topic_link, direct_recipient_mentions, normalize_note, widget_label,
    },
    reminder_quote::append_quote,
    scheduled_input::{self, ArgumentKind, ScheduledArgument},
    url_fragments::{encode_channel, encode_hash_component, encode_user_ids},
};

pub(super) const MESSAGE_ID: &str = "message_id";
pub(super) const NOTE: &str = "note";

pub(super) fn django_fallback(browser: bool) -> Response {
    let location = if browser {
        "@zulip_django_reminders_web"
    } else {
        "@zulip_django_reminders_api"
    };
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", location)],
    )
        .into_response()
}

pub(super) struct ReminderWrite {
    pub target: i32,
    pub note: String,
    pub timestamp: i64,
}

struct Target<'a> {
    id: i32,
    content: &'a str,
    author: i32,
    author_name: &'a str,
    conversation: Conversation<'a>,
}

enum Conversation<'a> {
    Channel {
        id: i64,
        name: &'a str,
        topic: &'a str,
    },
    Direct {
        members: Vec<i32>,
        names: Vec<&'a str>,
    },
}

impl ReminderWrite {
    pub fn from_form(form: &Form, note_limit: usize) -> Option<Self> {
        if form.post_value("method").is_some() {
            return None;
        }
        let ScheduledArgument::Integer(id) =
            scheduled_input::parse(form.value(MESSAGE_ID)?, ArgumentKind::Integer)?
        else {
            return None;
        };
        let note = form.value(NOTE).unwrap_or("");
        if note.contains('\0') || normalize_note(note, note_limit).is_none() {
            return None;
        }
        Some(Self {
            target: id.try_into().ok()?,
            note: note.to_owned(),
            timestamp: scheduled_messages::timestamp(form)?,
        })
    }

    pub async fn prepare<'tx>(
        &self,
        transaction: Transaction<'tx>,
        sender: i32,
        realm: i32,
        config: &ScheduledWriteConfig,
        locales: &Locales,
    ) -> Result<Preparation<'tx>, Error> {
        let Some(origin) = config.realm_urls.get(&realm) else {
            return Ok(Preparation::Delegate);
        };
        let Some(row) = reminder_target(&transaction, sender, realm, self.target).await? else {
            return Ok(Preparation::Delegate);
        };
        let note = trim_message_body(&self.note);
        let Some(content) =
            format_reminder(&row, self.target, origin, note, config.max_message_length)?
        else {
            return Ok(Preparation::Delegate);
        };
        ScheduledWrite::reminder(sender, content, config.clone())
            .prepare(transaction, sender, realm, locales)
            .await
    }
}

pub(super) async fn reminder_target(
    transaction: &Transaction<'_>,
    sender: i32,
    realm: i32,
    target: i32,
) -> Result<Option<tokio_postgres::Row>, Error> {
    // Read the quoted content and check its access grant in one snapshot.
    static SQL: LazyLock<String> = LazyLock::new(|| {
        format!(
            "{VISIBLE_MESSAGE}
             SELECT m.content, m.sender_id, author.full_name,
                 channel.id AS channel_id, channel.name, m.subject, members.ids, members.names
             FROM visible
             JOIN zulip.zerver_message AS m ON m.id = visible.id
             JOIN zulip.zerver_recipient AS recipient ON recipient.id = m.recipient_id
             JOIN zulip.zerver_realm AS realm ON realm.id = m.realm_id
             JOIN zulip.zerver_userprofile AS author ON author.id = m.sender_id
             LEFT JOIN zulip.zerver_stream AS channel
                 ON recipient.type = 2 AND channel.id = recipient.type_id AND channel.realm_id = $2
             CROSS JOIN LATERAL (
                 SELECT array_agg(u.id ORDER BY u.id) AS ids,
                        array_agg(u.full_name ORDER BY u.id) AS names,
                        bool_and(u.realm_id = $2) AS same_realm
                 FROM zulip.zerver_subscription AS s
                 JOIN zulip.zerver_userprofile AS u ON u.id = s.user_profile_id
                 WHERE recipient.type = 3 AND s.recipient_id = recipient.id
             ) AS members
             WHERE m.realm_id = $2 AND author.realm_id = $2 AND realm.default_language = 'en'
               AND (
                 (m.is_channel_message AND channel.id IS NOT NULL)
                 OR (NOT m.is_channel_message AND recipient.type = 3 AND members.same_realm
                     AND $1 = ANY(members.ids) AND m.sender_id = ANY(members.ids))
               )"
        )
    });
    transaction
        .query_opt(SQL.as_str(), &[&sender, &realm, &i64::from(target)])
        .await
}

impl<'a> Target<'a> {
    fn from_row(row: &'a tokio_postgres::Row, id: i32) -> Result<Self, Error> {
        let conversation = if let Some(id) = row.try_get("channel_id")? {
            Conversation::Channel {
                id,
                name: row.try_get("name")?,
                topic: row.try_get("subject")?,
            }
        } else {
            Conversation::Direct {
                members: row.try_get("ids")?,
                names: row.try_get("names")?,
            }
        };
        Ok(Self {
            id,
            content: row.try_get(0)?,
            author: row.try_get(1)?,
            author_name: row.try_get(2)?,
            conversation,
        })
    }

    fn reminder_content(self, origin: &str, note: &str, max_length: usize) -> Option<String> {
        let mut body = match self.conversation {
            Conversation::Channel { .. } => "You requested a reminder for the following message.",
            Conversation::Direct { .. } => {
                "You requested a reminder for the following direct message."
            }
        }
        .to_owned();
        if !note.is_empty() {
            body.push_str(" Note:\n > ");
            body.push_str(note);
        }
        body.push_str("\n\n");
        let widget = widget_label(self.content);
        let author = format!("@_**{}|{}**", self.author_name, self.author);
        let caption = match self.conversation {
            Conversation::Channel { id, name, topic } => {
                let channel = encode_channel(id, name, false);
                let topic_slug = encode_hash_component(topic);
                let narrow = format!("#narrow/channel/{channel}/topic/{topic_slug}");
                let url = format!("{origin}/{narrow}/near/{}", self.id);
                let link = channel_topic_link(name, topic, &format!("{narrow}/with/{}", self.id));
                if let Some(widget) = widget {
                    format!("{author} [sent]({url}) a {widget} in {link}.")
                } else {
                    format!("{author} [said]({url}) in {link}:")
                }
            }
            Conversation::Direct { members, names } => {
                let slug = encode_user_ids(members.iter().copied().map(i64::from).collect(), false);
                let url = format!("{origin}/#narrow/dm/{slug}/near/{}", self.id);
                let mentions =
                    direct_recipient_mentions(self.author, members.into_iter().zip(names));
                if let Some((last, others)) = mentions.split_last() {
                    let recipients = match others {
                        [] => last.clone(),
                        [first] => format!("{first} and {last}"),
                        others => format!("{}, and {last}", others.join(", ")),
                    };
                    if let Some(widget) = widget {
                        format!("{author} [sent]({url}) a {widget} to {recipients}.")
                    } else {
                        format!("{author} [said]({url}) to {recipients}:")
                    }
                } else if let Some(widget) = widget {
                    format!("You [sent]({url}) yourself a {widget}.")
                } else {
                    format!("You [sent]({url}) a note to yourself:")
                }
            }
        };
        body.push_str(&caption);
        if widget.is_some() {
            Some(body)
        } else {
            body.push('\n');
            append_quote(&body, self.content, max_length)
        }
    }
}

pub(super) fn format_reminder(
    row: &tokio_postgres::Row,
    id: i32,
    origin: &str,
    note: &str,
    max_length: usize,
) -> Result<Option<String>, Error> {
    Ok(Target::from_row(row, id)?.reminder_content(origin, note, max_length))
}
