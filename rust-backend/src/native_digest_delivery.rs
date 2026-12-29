//! Render queued digest notifications after rechecking the recipient's access.

use serde::Deserialize;
use tokio_postgres::{Error, Transaction};

use crate::{
    message_catalogs::MessageCatalogs, native_mail_job::TextEmail,
    url_fragments::decode_hash_component_valid_utf8,
};

#[derive(Deserialize)]
struct Scheduled {
    template_prefix: String,
    language: Option<String>,
    context: Context,
}

#[derive(Deserialize)]
struct Context {
    realm_name: String,
    realm_url: String,
    unsubscribe_link: String,
    show_message_content: bool,
    #[serde(default)]
    corporate_enabled: bool,
    #[serde(default)]
    new_messages_count: u64,
    #[serde(default)]
    new_streams_count: u64,
    #[serde(default)]
    message_content_disabled_by_realm: bool,
    #[serde(default)]
    message_content_disabled_by_user: bool,
    hot_conversations: Option<serde_json::Value>,
    new_channels: Option<serde_json::Value>,
}

struct Content {
    hot_conversations: Vec<Conversation>,
    new_channels: Option<ChannelLabels>,
}

#[derive(Deserialize)]
struct Conversation {
    participants: Vec<String>,
    count: i64,
    first_few_messages: MessageList,
}

#[derive(Deserialize)]
struct MessageList {
    header: Header,
    senders: Vec<Sender>,
}

#[derive(Deserialize)]
struct Header {
    plain: String,
    html: String,
}

#[derive(Deserialize)]
struct Sender {
    content: Vec<Excerpt>,
}

#[derive(Deserialize)]
struct Excerpt {
    plain: String,
}

#[derive(Deserialize)]
struct ChannelLabels {
    #[serde(default)]
    plain: Vec<String>,
    #[serde(default)]
    html: Vec<String>,
}

pub(super) struct Recipient<'a> {
    pub id: i32,
    pub realm: i32,
    pub email: String,
    pub language: &'a str,
    pub allows_message_content: bool,
}

struct Translation<'a> {
    catalogs: &'a MessageCatalogs,
    language: &'a str,
}

impl Translation<'_> {
    fn get<'a>(&'a self, message: &'a str) -> &'a str {
        self.catalogs.gettext(self.language, message)
    }

    fn interpolate(&self, message: &str, values: &[(&str, &str)]) -> String {
        substitute(self.get(message), values)
            .or_else(|| substitute(message, values))
            .expect("digest template substitutions are defined")
    }
}

// Catalogs use named Python-style placeholders, which translators can reorder.
fn substitute(mut template: &str, values: &[(&str, &str)]) -> Option<String> {
    let mut output = String::new();
    while let Some((literal, suffix)) = template.split_once('%') {
        output.push_str(literal);
        if let Some(after) = suffix.strip_prefix('%') {
            output.push('%');
            template = after;
            continue;
        }
        let (key, after) = suffix.strip_prefix('(')?.split_once(")s")?;
        output.push_str(values.iter().find(|(name, _)| *name == key)?.1);
        template = after;
    }
    output.push_str(template);
    Some(output)
}

pub(super) async fn render(
    tx: &Transaction<'_>,
    raw: &str,
    user: Recipient<'_>,
    catalogs: &MessageCatalogs,
) -> Result<Option<(TextEmail, Option<String>)>, Error> {
    let Ok(Scheduled {
        template_prefix,
        language,
        context,
    }) = serde_json::from_str(raw)
    else {
        return Ok(None);
    };
    let language = language.as_deref().unwrap_or(user.language);
    if template_prefix != "zerver/emails/digest"
        || !(language == "en"
            || language.starts_with("en-")
            || catalogs.catalog(language).is_some())
        || context.corporate_enabled
        || !context.valid_links()
    {
        return Ok(None);
    }
    let translation = Translation { catalogs, language };
    let body = if context.show_message_content {
        if !user.allows_message_content {
            return Ok(None);
        }
        let Some(content) = context.content() else {
            return Ok(None);
        };
        if !content
            .can_show_channels(tx, &user, &context.realm_url)
            .await?
        {
            return Ok(None);
        }
        content.conversations(&translation)
    } else {
        context.summary(&translation)
    };
    Ok(body.map(|body| {
        let origin = context.realm_url;
        let unsubscribe = context.unsubscribe_link;
        let mail = TextEmail {
            recipient: user.email,
            subject: translation.interpolate("Zulip digest for %(realm_name)s", &[("realm_name", &context.realm_name)]),
            body: format!(
                "{body}\n\n{}\n\n--\n{}\n\n{origin}/#settings/notifications\n\n{}\n\n{unsubscribe}\n",
                translation.interpolate("Log in to Zulip to catch up: %(organization_url)s.", &[("organization_url", &origin)]),
                translation.get("Manage email preferences:"),
                translation.get("Unsubscribe from digest emails:"),
            ),
        };
        (mail, Some(unsubscribe))
    }))
}

impl Context {
    fn valid_links(&self) -> bool {
        let Ok(origin) = url::Url::parse(&self.realm_url) else {
            return false;
        };
        if origin.scheme() != "https" || origin.origin().ascii_serialization() != self.realm_url {
            return false;
        }
        let Some(key) = self
            .unsubscribe_link
            .strip_prefix(&self.realm_url)
            .and_then(|path| path.strip_prefix("/accounts/unsubscribe/digest/"))
        else {
            return false;
        };
        match key.len() {
            24 => key.bytes().all(|b| matches!(b, b'a'..=b'z' | b'2'..=b'7')),
            40 => key
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()),
            _ => false,
        }
    }

    fn summary(&self, translation: &Translation<'_>) -> Option<String> {
        let realm = &self.realm_name;
        let origin = &self.realm_url;
        let summary = match (self.new_messages_count, self.new_streams_count) {
            (0, 0) => return None,
            (0, _) => "There are %(new_streams_count)s new channels in %(realm_name)s.",
            (_, 0) => "You have %(new_messages_count)s new messages in %(realm_name)s.",
            _ => {
                "You have %(new_messages_count)s new messages, and there are %(new_streams_count)s new channels in %(realm_name)s."
            }
        };
        let summary = translation.interpolate(
            summary,
            &[
                ("realm_name", realm),
                ("new_messages_count", &self.new_messages_count.to_string()),
                ("new_streams_count", &self.new_streams_count.to_string()),
            ],
        );
        let privacy = if self.message_content_disabled_by_realm {
            translation.interpolate(
                "This email does not include message content because your organization hides message content in email notifications. See %(hide_content_url)s for more details.",
                &[("hide_content_url", &format!("{origin}/help/hide-message-content-in-emails"))],
            )
        } else if self.message_content_disabled_by_user {
            translation.interpolate(
                "This email does not include message content because you have chosen to hide message content in email notifications. See %(help_url)s for more details.",
                &[("help_url", &format!("{origin}/help/email-notifications#hide-message-content"))],
            )
        } else {
            return None;
        };
        Some(format!("{summary}\n\n{privacy}"))
    }

    fn content(&self) -> Option<Content> {
        Some(Content {
            hot_conversations: self
                .hot_conversations
                .as_ref()
                .map(Vec::deserialize)
                .transpose()
                .ok()?
                .unwrap_or_default(),
            new_channels: self
                .new_channels
                .as_ref()
                .map(ChannelLabels::deserialize)
                .transpose()
                .ok()?,
        })
    }
}

impl Content {
    fn conversations(&self, translation: &Translation<'_>) -> Option<String> {
        let mut sections = Vec::new();
        for conversation in &self.hot_conversations {
            let mut lines = vec![conversation.first_few_messages.header.plain.clone()];
            for sender in &conversation.first_few_messages.senders {
                lines.extend(sender.content.iter().map(|message| message.plain.clone()));
            }
            if conversation.count > 0 {
                let people = display_list(&conversation.participants, 4)?;
                let plural = if conversation.count == 1 { "" } else { "s" };
                lines.push(format!(
                    "+ {} more message{plural} by {people}.",
                    conversation.count
                ));
            }
            sections.push(lines.join("\n"));
        }
        if let Some(channels) = &self.new_channels
            && !channels.plain.is_empty()
        {
            sections.push(format!(
                "** {} **\n    {}.",
                translation.get("New channels"),
                display_list(&channels.plain, 1000)?
            ));
        }
        (!sections.is_empty()).then(|| sections.join("\n\n"))
    }

    async fn can_show_channels(
        &self,
        tx: &Transaction<'_>,
        user: &Recipient<'_>,
        origin: &str,
    ) -> Result<bool, Error> {
        let mut streams = Vec::with_capacity(self.hot_conversations.len());
        let mut topics = Vec::with_capacity(self.hot_conversations.len());
        for conversation in &self.hot_conversations {
            let mut links = hrefs(&conversation.first_few_messages.header.html);
            let stream = links.next().and_then(|link| channel_link(origin, link));
            let topic = links.next().and_then(|link| channel_link(origin, link));
            let (Some((stream, "")), Some((topic_stream, topic))) = (stream, topic) else {
                return Ok(false);
            };
            let Some(topic) = topic
                .strip_prefix("topic/")
                .and_then(decode_hash_component_valid_utf8)
            else {
                return Ok(false);
            };
            if stream != topic_stream {
                return Ok(false);
            }
            streams.push(stream);
            topics.push(topic);
        }
        let mut new_streams = Vec::new();
        if let Some(channels) = &self.new_channels {
            if channels.html.len() != channels.plain.len() {
                return Ok(false);
            }
            for html in &channels.html {
                let Some((id, "")) = hrefs(html)
                    .next()
                    .and_then(|link| channel_link(origin, link))
                else {
                    return Ok(false);
                };
                new_streams.push(id);
            }
        }
        tx.query_one(
            "WITH topics AS (SELECT * FROM unnest($3::bigint[], $4::text[]) AS topic(stream_id, name))
            SELECT NOT EXISTS (
                SELECT FROM topics LEFT JOIN zulip.zerver_stream channel ON channel.id = topics.stream_id
                WHERE channel.id IS NULL OR channel.realm_id <> $1 OR channel.deactivated
                   OR NOT EXISTS (SELECT FROM zulip.zerver_subscription sub
                       WHERE sub.recipient_id = channel.recipient_id AND sub.user_profile_id = $2
                         AND sub.active AND sub.is_user_active AND NOT sub.is_muted)
                   OR EXISTS (SELECT FROM zulip.zerver_usertopic preference
                       WHERE preference.user_profile_id = $2 AND preference.stream_id = channel.id
                         AND upper(preference.topic_name) = upper(topics.name) AND preference.visibility_policy = 1)
            ) AND NOT EXISTS (
                SELECT FROM unnest($5::bigint[]) AS candidate(id)
                LEFT JOIN zulip.zerver_stream channel ON channel.id = candidate.id
                JOIN zulip.zerver_userprofile actor ON actor.id = $2
                WHERE channel.id IS NULL OR channel.realm_id <> $1 OR channel.deactivated
                   OR NOT (channel.is_web_public OR (NOT channel.invite_only AND actor.role <> 600))
            )",
            &[&user.realm, &user.id, &streams, &topics, &new_streams],
        ).await?.try_get(0)
    }
}

fn hrefs(html: &str) -> impl Iterator<Item = &str> {
    html.split("href='")
        .skip(1)
        .filter_map(|text| text.split_once('\'').map(|(url, _)| url))
}

fn channel_link<'a>(origin: &str, link: &'a str) -> Option<(i64, &'a str)> {
    let fragment = link
        .strip_prefix(origin)?
        .strip_prefix("/#narrow/channel/")?;
    let (channel, rest) = fragment.split_once('/').unwrap_or((fragment, ""));
    let id = channel
        .split_once('-')
        .map_or(channel, |(id, _)| id)
        .parse()
        .ok()?;
    Some((id, rest))
}

fn display_list(items: &[String], limit: usize) -> Option<String> {
    if items.len() > limit {
        let count = items.len() - limit;
        let plural = if count == 1 { "" } else { "s" };
        Some(format!(
            "{} and {count} other{plural}",
            items[..limit].join(", ")
        ))
    } else if let Some((last, rest)) = items.split_last() {
        if rest.is_empty() {
            Some(last.clone())
        } else {
            Some(format!("{} and {last}", rest.join(", ")))
        }
    } else {
        None
    }
}
