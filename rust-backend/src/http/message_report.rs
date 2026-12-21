use std::sync::LazyLock;

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use tokio_postgres::{Error, Transaction};

use super::{
    ScheduledWriteConfig,
    activity::ActivityPublisher,
    channel_send,
    form::Form,
    message_access::VISIBLE_MESSAGE,
    message_send::{self, DirectMode},
    scheduled_body::Body,
};
use crate::{
    draft_recipients::is_cross_realm_bot,
    url_fragments::{encode_channel, encode_hash_component},
};

pub(super) const FIELDS: &[&str] = &["client", "description", "report_type"];

pub(super) struct Input {
    pub id: i64,
    reason: &'static str,
    description: String,
}

impl Input {
    pub fn from_form(id: i64, form: &Form) -> Option<Self> {
        if form.value("method").is_some() {
            return None;
        }
        let reason = match form.value("report_type")? {
            "spam" => "Spam",
            "harassment" => "Harassment",
            "inappropriate" => "Inappropriate content",
            "norms" => "Violates community norms",
            "other" => "Other reason",
            _ => return None,
        };
        let description = form.value("description").unwrap_or_default();
        if (description.is_empty() && reason == "Other reason")
            || (!description.is_empty() && !plain_prose(description))
            || description.len() > 1000
        {
            return None;
        }
        Some(Self {
            id,
            reason,
            description: description.to_owned(),
        })
    }
}

fn plain_prose(text: &str) -> bool {
    let body = text.strip_suffix('.').unwrap_or(text);
    body.trim() == body
        && body.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        && body
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b' ' | b',' | b'!' | b'?'))
}

fn plain_name(text: &str) -> bool {
    !text.is_empty()
        && text.trim() == text
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b' ' | b'-' | b'_'))
}

pub(super) struct Prepared<'channel, 'direct> {
    channel: channel_send::Prepared<'channel>,
    confirmation: message_send::PreparedDirect<'direct>,
    confirmation_input: message_send::Input,
    client: i32,
}

pub(super) async fn prepare<'channel, 'direct>(
    (channel, direct): (Transaction<'channel>, Transaction<'direct>),
    config: &ScheduledWriteConfig,
    bot_email: &str,
    (actor, realm): (i32, i32),
    input: &Input,
) -> Result<Option<Prepared<'channel, 'direct>>, Error> {
    let (Some(bots), Some(origin)) = (
        config.cross_realm_bot_emails.as_deref(),
        config.realm_urls.get(&realm),
    ) else {
        return Ok(None);
    };
    if config.send_cache.is_none() || !is_cross_realm_bot(bot_email, bots) {
        return Ok(None);
    }
    static QUERY: LazyLock<String> = LazyLock::new(|| {
        format!(
        "{VISIBLE_MESSAGE}
         SELECT m.subject, m.content, reporter.full_name, sender.full_name, sender.id,
             source.id, source.name, moderation.id, moderation.topics_policy,
             to_char(m.date_sent AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS') AS sent,
             bot.id, internal.id
         FROM visible JOIN zulip.zerver_message m ON m.id=visible.id
         JOIN zulip.zerver_userprofile reporter ON reporter.id=visible.viewer_id
         JOIN zulip.zerver_userprofile sender ON sender.id=m.sender_id
         JOIN zulip.zerver_realm r ON r.id=reporter.realm_id
         JOIN zulip.zerver_stream source ON source.recipient_id=m.recipient_id
         JOIN zulip.zerver_stream moderation ON moderation.id=r.moderation_request_channel_id
         JOIN zulip.zerver_userprofile bot ON upper(bot.email::text)=upper($4::text)
         JOIN zulip.zerver_client internal ON internal.name='Internal'
         WHERE m.realm_id=$2 AND NOT r.deactivated AND moderation.realm_id=$2
           AND reporter.role<>600 AND NOT reporter.is_bot AND reporter.default_language='en'
           AND r.default_language='en' AND sender.realm_id=$2
           AND m.is_channel_message AND NOT source.invite_only AND NOT source.deactivated
           AND moderation.invite_only AND NOT moderation.is_web_public AND NOT moderation.deactivated
           AND NOT m.has_attachment AND NOT m.has_image AND NOT m.has_link
           AND bot.is_active AND bot.is_bot
           AND NOT EXISTS (SELECT 1 FROM zulip.zerver_realmfilter WHERE realm_id=$2)"
    )
    });
    let Some(row) = channel
        .query_opt(QUERY.as_str(), &[&actor, &realm, &input.id, &bot_email])
        .await?
    else {
        return Ok(None);
    };
    let (subject, content, reporter, sender): (&str, &str, &str, &str) = (
        row.try_get(0)?,
        row.try_get(1)?,
        row.try_get(2)?,
        row.try_get(3)?,
    );
    let (sender_id, source_id, source): (i32, i64, &str) =
        (row.try_get(4)?, row.try_get(5)?, row.try_get(6)?);
    let (moderation_id, policy, stamp, bot, client): (i64, i16, &str, i32, i32) = (
        row.try_get(7)?,
        row.try_get(8)?,
        row.try_get(9)?,
        row.try_get(10)?,
        row.try_get(11)?,
    );
    if ![subject, reporter, sender, source]
        .into_iter()
        .all(plain_name)
        || !plain_prose(content)
        || content.len() > config.max_message_length.saturating_sub(1500)
        || sender.len() + " moderation".len() > 60
        || content.contains("  ")
        || input.description.contains("  ")
    {
        return Ok(None);
    }
    let topic = if policy == 4 {
        String::new()
    } else {
        format!("{sender} moderation")
    };
    let needle = format!(
        "#narrow/{}/topic/{}/near/{}",
        encode_channel(source_id, source, true),
        encode_hash_component(subject),
        input.id,
    );
    let detail = if input.description.is_empty() {
        String::new()
    } else {
        format!(" {}", input.description)
    };
    let reason = input.reason;
    let text = format!(
        "@_**{reporter}|{actor}** reported a message sent by @_**{sender}|{sender_id}** at <time:{stamp}+00:00>.\n\
         ```quote\n**{reason}**.{detail}\n```\n\n``` spoiler Original message at #**{source}>{subject}@{}**\n{content}\n```",
        input.id,
    );
    let html = format!(
        "<p><span class=\"user-mention silent\" data-user-id=\"{actor}\">{reporter}</span> reported a message sent by \
         <span class=\"user-mention silent\" data-user-id=\"{sender_id}\">{sender}</span> at \
         <time datetime=\"{stamp}Z\">{stamp}+00:00</time>.</p>\n\
         <blockquote>\n<p><strong>{reason}</strong>.{detail}</p>\n</blockquote>\n\
         <div class=\"spoiler-block\"><div class=\"spoiler-header\">\n\
         <p>Original message at <a class=\"message-link\" href=\"/{needle}\">#{source} &gt; {subject} @ 💬</a></p>\n\
         </div><div class=\"spoiler-content\" aria-hidden=\"true\">\n<p>{content}</p>\n</div></div>"
    );
    let Some(channel) = channel_send::Target::for_stream_id(moderation_id, topic)
        .prepare_report(
            channel,
            config,
            bot,
            realm,
            Body::without_uploads(text, html),
        )
        .await?
    else {
        return Ok(None);
    };
    let lower_reason = reason.to_ascii_lowercase();
    let text = format!("You reported [a message]({origin}/{needle}) for {lower_reason}.");
    let html =
        format!("<p>You reported <a href=\"{needle}\">a message</a> for {lower_reason}.</p>");
    let body = Body::without_uploads(text.clone(), html);
    let confirmation_input = message_send::Input::internal_direct(text, actor);
    let Some(confirmation) = confirmation_input
        .prepare_direct(
            direct,
            config,
            bot,
            realm,
            &[actor],
            DirectMode::BotMessage(body),
        )
        .await?
    else {
        return Ok(None);
    };
    Ok(Some(Prepared {
        channel,
        confirmation,
        confirmation_input,
        client,
    }))
}

impl Prepared<'_, '_> {
    pub(super) async fn send(
        self,
        config: &ScheduledWriteConfig,
        activity: &ActivityPublisher,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let cache = config.send_cache.as_ref().expect("report message cache");
        self.channel
            .send(
                &self.confirmation_input,
                (self.client, "Internal"),
                cache,
                activity,
            )
            .await?;
        self.confirmation
            .send(
                &self.confirmation_input,
                (self.client, "Internal"),
                cache,
                activity,
            )
            .await?;
        Ok(())
    }
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let target = if browser {
        "@zulip_django_message_report_web"
    } else {
        "@zulip_django_message_report_api"
    };
    (StatusCode::NOT_IMPLEMENTED, [("x-accel-redirect", target)]).into_response()
}
