use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use tokio_postgres::{Error, Transaction};

use super::{
    ScheduledWriteConfig,
    activity::ActivityPublisher,
    form::Form,
    locale::Locales,
    message_send::{DirectMode, Input, PreparedDirect},
    realm_write::RealmWrite,
};
use crate::{
    draft_recipients::is_cross_realm_bot, draft_text::normalize_body,
    reminder_quote::unused_fence_length,
};

pub(super) const PATH: &str = "/api/v1/realm/test_welcome_bot_custom_message";
pub(super) const SESSION_PATH: &str = "/json/realm/test_welcome_bot_custom_message";
pub(super) const FIELDS: &[&str] = &["client", "welcome_message_custom_text"];

pub(super) fn from_form(form: &Form) -> Option<&str> {
    if form.value("method").is_some() {
        return None;
    }
    let text = form.value("welcome_message_custom_text")?;
    (!text.is_empty()
        && !text.contains(['\0', '@'])
        && !text.contains("#**")
        && text.chars().count() <= 8000)
        .then_some(text)
}

pub(super) struct Prepared<'a> {
    input: Input,
    message: PreparedDirect<'a>,
    client: i32,
}

pub(super) async fn prepare<'a>(
    transaction: Transaction<'a>,
    config: &ScheduledWriteConfig,
    actor: (i32, i32),
    text: &str,
    (locales, language): (&Locales, &str),
) -> Result<Option<Prepared<'a>>, Error> {
    let (Some(email), Some(bots)) = (&config.welcome_bot, &config.cross_realm_bot_emails) else {
        return Ok(None);
    };
    if !is_cross_realm_bot(email, bots) {
        return Ok(None);
    }
    let (recipient, realm) = actor;
    let write = RealmWrite::lock(transaction, recipient, realm).await?;
    if !write.is_administrator() {
        return Ok(None);
    }
    let Some(row) = write
        .transaction
        .query_opt(
            "SELECT bot.id, c.id
         FROM zulip.zerver_userprofile bot
         JOIN zulip.zerver_client c ON c.name = 'Internal'
         WHERE upper(bot.email::text) = upper($1::text) AND bot.is_bot AND bot.is_active",
            &[&email],
        )
        .await?
    else {
        return Ok(None);
    };
    let sender: i32 = row.try_get(0)?;
    let introduction = locales
        .gettext(language, "A note from {admin_group_syntax}:")
        .replace("{admin_group_syntax}", "@_*role:administrators*");
    let fence = "`".repeat(unused_fence_length(text.as_bytes()));
    let content = format!("{introduction}\n{fence}quote\n{text}\n{fence}");
    let Ok(content) = normalize_body(&content, config.max_message_length) else {
        return Ok(None);
    };
    let input = Input::internal_direct(content.into_owned(), recipient);
    let Some(message) = input
        .prepare_direct(
            write.transaction,
            config,
            sender,
            realm,
            &[recipient],
            DirectMode::Welcome,
        )
        .await?
    else {
        return Ok(None);
    };
    Ok(Some(Prepared {
        input,
        message,
        client: row.try_get(1)?,
    }))
}

impl Prepared<'_> {
    pub(super) async fn send(
        self,
        config: &ScheduledWriteConfig,
        activity: &ActivityPublisher,
    ) -> Result<i32, Box<dyn std::error::Error + Send + Sync>> {
        let cache = config
            .send_cache
            .as_ref()
            .expect("welcome messages require the message cache");
        let (id, _) = self
            .message
            .send(&self.input, (self.client, "Internal"), cache, activity)
            .await?;
        Ok(id)
    }
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let target = if browser {
        "@zulip_django_welcome_message_web"
    } else {
        "@zulip_django_welcome_message_api"
    };
    (StatusCode::NOT_IMPLEMENTED, [("x-accel-redirect", target)]).into_response()
}
