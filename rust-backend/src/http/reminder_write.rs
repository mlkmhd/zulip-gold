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
    reminder_context::{normalize_note, widget_label},
    reminder_quote::append_quote,
    scheduled_input::{self, ArgumentKind, ScheduledArgument},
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
        // A self-DM still requires a UserMessage row for access. Other
        // conversations need their own caption and access checks.
        let Some(row) = transaction
            .query_opt(
                "SELECT m.content FROM zulip.zerver_message AS m
             JOIN zulip.zerver_recipient AS recipient ON recipient.id = m.recipient_id
             JOIN zulip.zerver_realm AS realm ON realm.id = m.realm_id
             WHERE m.id = $1::integer AND m.realm_id = $3 AND m.sender_id = $2
               AND NOT m.is_channel_message
               AND realm.default_language = 'en' AND recipient.type = 3
               AND ARRAY(
                 SELECT user_profile_id FROM zulip.zerver_subscription
                 WHERE recipient_id = recipient.id
               ) = ARRAY[$2]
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
        let target: &str = row.try_get(0)?;
        let note = trim_message_body(&self.note);
        let Some(content) = reminder_content(
            origin,
            sender,
            self.target,
            target,
            note,
            config.max_message_length,
        ) else {
            return Ok(Preparation::Delegate);
        };
        ScheduledWrite::reminder(sender, content, config.clone())
            .prepare(transaction, sender, realm, locales)
            .await
    }
}

fn reminder_content(
    origin: &str,
    sender: i32,
    target: i32,
    content: &str,
    note: &str,
    max_length: usize,
) -> Option<String> {
    let mut body = "You requested a reminder for the following direct message.".to_owned();
    if !note.is_empty() {
        body.push_str(" Note:\n > ");
        body.push_str(note);
    }
    let url = format!("{origin}/#narrow/dm/{sender}/near/{target}");
    if let Some(widget) = widget_label(content) {
        body.push_str(&format!("\n\nYou [sent]({url}) yourself a {widget}."));
        Some(body)
    } else {
        body.push_str(&format!("\n\nYou [sent]({url}) a note to yourself:\n"));
        append_quote(&body, content, max_length)
    }
}
