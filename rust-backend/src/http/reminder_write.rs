use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use tokio_postgres::{Error, Transaction};

use super::{
    ScheduledWriteConfig,
    form::Form,
    locale::Locales,
    scheduled_messages,
    scheduled_write::{Preparation, ScheduledWrite},
};
use crate::{
    draft_text::trim_message_body,
    reminder_context::{direct_recipient_mentions, normalize_note, widget_label},
    reminder_quote::append_quote,
    scheduled_input::{self, ArgumentKind, ScheduledArgument},
    url_fragments::encode_user_ids,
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

struct DirectTarget<'a> {
    id: i32,
    content: &'a str,
    author: i32,
    author_name: &'a str,
    members: Vec<i32>,
    names: Vec<&'a str>,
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
        // A DM always requires a UserMessage row. Leave cross-realm bots and
        // imported messages with inconsistent recipient data to Django.
        let Some(row) = transaction
            .query_opt(
                "SELECT m.content, m.sender_id, author.full_name, members.ids, members.names
             FROM zulip.zerver_message AS m
             JOIN zulip.zerver_recipient AS recipient ON recipient.id = m.recipient_id
             JOIN zulip.zerver_realm AS realm ON realm.id = m.realm_id
             JOIN zulip.zerver_userprofile AS author ON author.id = m.sender_id
             CROSS JOIN LATERAL (
                 SELECT array_agg(u.id ORDER BY u.id) AS ids,
                        array_agg(u.full_name ORDER BY u.id) AS names,
                        bool_and(u.realm_id = $3) AS same_realm
                 FROM zulip.zerver_subscription AS s
                 JOIN zulip.zerver_userprofile AS u ON u.id = s.user_profile_id
                 WHERE s.recipient_id = recipient.id
             ) AS members
             WHERE m.id = $1::integer AND m.realm_id = $3
               AND NOT m.is_channel_message
               AND realm.default_language = 'en' AND recipient.type = 3
               AND members.same_realm AND $2 = ANY(members.ids) AND m.sender_id = ANY(members.ids)
               AND EXISTS (
                 SELECT 1 FROM zulip.zerver_usermessage
                 WHERE message_id = m.id AND user_profile_id = $2
               )",
                &[&self.target, &sender, &realm],
            )
            .await?
        else {
            return Ok(Preparation::Delegate);
        };
        let target = DirectTarget {
            id: self.target,
            content: row.try_get(0)?,
            author: row.try_get(1)?,
            author_name: row.try_get(2)?,
            members: row.try_get(3)?,
            names: row.try_get(4)?,
        };
        let note = trim_message_body(&self.note);
        let Some(content) = target.reminder_content(origin, note, config.max_message_length) else {
            return Ok(Preparation::Delegate);
        };
        ScheduledWrite::reminder(sender, content, config.clone())
            .prepare(transaction, sender, realm, locales)
            .await
    }
}

impl DirectTarget<'_> {
    fn reminder_content(self, origin: &str, note: &str, max_length: usize) -> Option<String> {
        let mut body = "You requested a reminder for the following direct message.".to_owned();
        if !note.is_empty() {
            body.push_str(" Note:\n > ");
            body.push_str(note);
        }
        body.push_str("\n\n");
        let slug = encode_user_ids(self.members.iter().copied().map(i64::from).collect(), false);
        let url = format!("{origin}/#narrow/dm/{slug}/near/{}", self.id);
        let widget = widget_label(self.content);
        let mentions =
            direct_recipient_mentions(self.author, self.members.into_iter().zip(self.names));
        if let Some((last, others)) = mentions.split_last() {
            let recipients = match others {
                [] => last.clone(),
                [first] => format!("{first} and {last}"),
                others => format!("{}, and {last}", others.join(", ")),
            };
            let author = format!("@_**{}|{}**", self.author_name, self.author);
            if let Some(widget) = widget {
                body.push_str(&format!(
                    "{author} [sent]({url}) a {widget} to {recipients}."
                ));
                return Some(body);
            }
            body.push_str(&format!("{author} [said]({url}) to {recipients}:\n"));
        } else {
            if let Some(widget) = widget {
                body.push_str(&format!("You [sent]({url}) yourself a {widget}."));
                return Some(body);
            }
            body.push_str(&format!("You [sent]({url}) a note to yourself:\n"));
        }
        append_quote(&body, self.content, max_length)
    }
}
