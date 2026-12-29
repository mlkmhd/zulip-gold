//! Select and format channel excerpts for the native weekly digest scheduler.

use std::sync::LazyLock;

use regex::{Captures, Regex};
use serde_json::{Value, json};
use tokio_postgres::{Error, Transaction};

use crate::{
    message_catalogs::MessageCatalogs,
    url_fragments::{encode_channel, encode_hash_component},
};

const ELIGIBLE: &str = "
SELECT u.id, u.role, r.name, u.default_language
FROM zulip.zerver_userprofile u JOIN zulip.zerver_realm r ON r.id = u.realm_id
WHERE r.id = $1 AND NOT r.deactivated AND r.digest_emails_enabled
  AND r.digest_weekday = extract(isodow FROM statement_timestamp() AT TIME ZONE 'UTC') - 1
  AND u.is_active AND NOT u.is_bot AND u.enable_digest_emails
  AND EXISTS (SELECT FROM unnest($2::text[]) language(code)
      WHERE u.default_language=language.code OR starts_with(u.default_language, language.code || '-'))
  AND r.message_content_allowed_in_email_notifications AND u.message_content_in_email_notifications
  AND NOT EXISTS (SELECT 1 FROM zulip.zerver_useractivityinterval activity
      WHERE activity.user_profile_id = u.id AND activity.\"end\" > statement_timestamp() - interval '5 days')
  AND NOT EXISTS (SELECT 1 FROM zulip.zerver_realmauditlog audit WHERE audit.realm_id = r.id
      AND audit.event_type = 133 AND audit.modified_user_id = u.id
      AND audit.event_time >= least(date_trunc('day', statement_timestamp(), 'UTC'), statement_timestamp() - interval '12 hours'))
ORDER BY u.id FOR NO KEY UPDATE OF u SKIP LOCKED";

const TOPICS: &str = "
WITH recent AS MATERIALIZED (
    SELECT channel.id AS stream, channel.name AS channel, m.subject, m.id, m.date_sent, m.content,
           sender.full_name, sender.is_bot
    FROM zulip.zerver_subscription sub JOIN zulip.zerver_stream channel ON channel.recipient_id = sub.recipient_id
    JOIN zulip.zerver_message m ON m.recipient_id = sub.recipient_id AND m.realm_id = channel.realm_id
    JOIN zulip.zerver_userprofile sender ON sender.id = m.sender_id
    WHERE channel.realm_id = $1 AND sub.user_profile_id = $2 AND sub.active AND sub.is_user_active
      AND NOT sub.is_muted AND NOT channel.deactivated AND m.is_channel_message
      AND m.date_sent > statement_timestamp() - interval '5 days'
      AND (NOT channel.invite_only OR channel.history_public_to_subscribers OR EXISTS (
          SELECT FROM zulip.zerver_usermessage receipt WHERE receipt.message_id = m.id AND receipt.user_profile_id = $2))
      AND NOT EXISTS (SELECT FROM zulip.zerver_realmauditlog audit
          WHERE audit.modified_stream_id = channel.id AND audit.modified_user_id = $2 AND audit.event_type IN (301,302,303)
            AND audit.event_time > statement_timestamp() - interval '5 days')
      AND NOT EXISTS (SELECT FROM zulip.zerver_usertopic preference
          WHERE preference.stream_id = channel.id AND preference.user_profile_id = $2
            AND upper(preference.topic_name) = upper(m.subject) AND preference.visibility_policy = 1)
), scores AS MATERIALIZED (
    SELECT stream, channel, subject, min(id) AS first_message,
           count(*) FILTER (WHERE NOT is_bot) AS length,
           coalesce(array_agg(DISTINCT full_name::text ORDER BY full_name::text) FILTER (WHERE NOT is_bot), '{}') AS participants
    FROM recent GROUP BY stream, channel, subject
), diverse AS MATERIALIZED (
    SELECT *, row_number() OVER (ORDER BY cardinality(participants) DESC, stream, first_message) AS position
    FROM scores ORDER BY cardinality(participants) DESC, stream, first_message LIMIT 2
), long AS MATERIALIZED (
    SELECT *, 2 + row_number() OVER (ORDER BY length DESC, stream, first_message) AS position
    FROM scores ORDER BY length DESC, stream, first_message LIMIT 4
), chosen AS (
    SELECT * FROM diverse
    UNION ALL SELECT * FROM long WHERE NOT EXISTS (SELECT FROM diverse WHERE diverse.first_message = long.first_message)
    ORDER BY position LIMIT 4
)
SELECT chosen.stream, chosen.channel, chosen.subject, chosen.length, chosen.participants,
       (SELECT jsonb_agg(jsonb_build_object('sender', sample.full_name, 'content', sample.content)
                        ORDER BY sample.date_sent, sample.id)::text
        FROM (SELECT * FROM recent WHERE recent.stream = chosen.stream AND recent.subject = chosen.subject
              ORDER BY id LIMIT 2) AS sample) AS excerpts
FROM chosen ORDER BY chosen.position";

const INSERT: &str = "
WITH token AS MATERIALIZED (
    SELECT left(replace(gen_random_uuid()::text || gen_random_uuid()::text, '-', ''), 40) AS value
), confirmation AS (
    INSERT INTO zulip.confirmation_confirmation (object_id,date_sent,confirmation_key,content_type_id,type,realm_id)
    SELECT $2::integer, statement_timestamp(), token.value, model.id, 4, $1 FROM token
    JOIN zulip.django_content_type model ON (model.app_label, model.model) = ('zerver','userprofile')
    RETURNING confirmation_key
), scheduled AS (
    INSERT INTO zulip.zerver_scheduledemail (realm_id,scheduled_timestamp,type,data)
    SELECT $1, statement_timestamp(), 2, jsonb_build_object(
        'template_prefix', 'zerver/emails/digest', 'language', $5::text,
        'context', $4::text::jsonb || jsonb_build_object('unsubscribe_link',
            $3::text || '/accounts/unsubscribe/digest/' || confirmation_key))::text
    FROM confirmation RETURNING id
), recipients AS (
    INSERT INTO zulip.zerver_scheduledemail_users (scheduledemail_id,userprofile_id)
    SELECT id, $2 FROM scheduled RETURNING userprofile_id
)
INSERT INTO zulip.zerver_realmauditlog
    (realm_id,modified_user_id,event_type,event_time,event_last_message_id,extra_data,backfilled)
SELECT $1,userprofile_id,133,statement_timestamp(),(SELECT max(id) FROM zulip.zerver_message),'{}',false
FROM recipients";

#[derive(serde::Deserialize)]
struct Excerpt {
    sender: String,
    content: String,
}

static TEXT_LINK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\[[^\s\x1c-\x1f]*\]\(([^\s\x1c-\x1f]*)\)").expect("valid email link regex")
});
static UPLOAD_LINK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"/user_uploads/[^\s\x1c-\x1f]*").expect("valid email upload link regex")
});
static FENCE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"^(?P<fence>~{3,}|",
        "`{3,}",
        r")[ ]*(?:\{?\.?(?P<lang>[a-zA-Z0-9_+-./#]+)[ ]*([^ ~`][^~`]*)?\}?)?$"
    ))
    .expect("valid email fence regex")
});

fn excerpt_text(content: &str, sender: Option<&str>, origin: &str, spoiler_notice: &str) -> String {
    let links = TEXT_LINK.replace_all(content, "$1");
    let content = UPLOAD_LINK.replace_all(&links, |matched: &Captures<'_>| {
        format!("{origin}{}", &matched[0])
    });
    let mut spoiler = None;
    let mut output = sender.map(|name| format!("{name}:\n")).unwrap_or_default();
    let mut first = true;
    let mut append = |line: &str| {
        if !first {
            output.push('\n');
        }
        first = false;
        output.push_str("> ");
        output.push_str(line);
    };
    for line in content.split('\n') {
        if let Some(matches) = FENCE.captures(line) {
            let fence = matches.name("fence").expect("fence is required").as_str();
            if matches
                .name("lang")
                .is_some_and(|language| language.as_str() == "spoiler")
            {
                spoiler = Some(fence);
                append(line);
                append(spoiler_notice);
            } else if spoiler == Some(fence) {
                spoiler = None;
                append(line);
            }
        } else if spoiler.is_none() {
            append(line);
        }
    }
    output
}

fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('\'', "&#39;")
        .replace('"', "&quot;")
}

fn sender_blocks(excerpts: Vec<Excerpt>, origin: &str, spoiler_notice: &str) -> Vec<Value> {
    let mut groups: Vec<(String, Vec<Value>)> = Vec::new();
    for excerpt in excerpts {
        let continuing = groups
            .last()
            .is_some_and(|(sender, _)| *sender == excerpt.sender);
        let plain = excerpt_text(
            &excerpt.content,
            (!continuing).then_some(excerpt.sender.as_str()),
            origin,
            spoiler_notice,
        );
        let item = json!({"plain": plain, "html": format!("<pre>{}</pre>", escape_html(&plain))});
        if continuing {
            groups
                .last_mut()
                .expect("continuing sender block exists")
                .1
                .push(item);
        } else {
            groups.push((excerpt.sender, vec![item]));
        }
    }
    groups
        .into_iter()
        .map(|(sender, content)| json!({"sender": sender, "content": content}))
        .collect()
}

pub(super) async fn enqueue(
    tx: &Transaction<'_>,
    realm: i32,
    origin: &str,
    catalogs: &MessageCatalogs,
    languages: &[&str],
) -> Result<(), Error> {
    let new_channels = tx.query(
        "SELECT id, name, is_web_public FROM zulip.zerver_stream WHERE realm_id=$1 AND NOT deactivated
           AND date_created > statement_timestamp() - interval '5 days' AND NOT invite_only ORDER BY id",
        &[&realm],
    ).await?;
    for recipient in tx.query(ELIGIBLE, &[&realm, &languages]).await? {
        let user: i32 = recipient.try_get("id")?;
        let role: i16 = recipient.try_get("role")?;
        let realm_name: &str = recipient.try_get("name")?;
        let language: &str = recipient.try_get("default_language")?;
        let spoiler_notice = format!(
            "({})",
            catalogs.gettext(language, "Open Zulip to see the spoiler content")
        );
        let mut channel_names = Vec::new();
        let mut channel_links = Vec::new();
        for channel in &new_channels {
            if role == 600 && !channel.try_get::<_, bool>("is_web_public")? {
                continue;
            }
            let id: i64 = channel.try_get("id")?;
            let name: &str = channel.try_get("name")?;
            let slug = encode_channel(id, name, false);
            channel_names.push(name);
            channel_links.push(format!(
                "<a href='{origin}/#narrow/channel/{slug}'>#{}</a>",
                escape_html(name)
            ));
        }
        let topics = tx.query(TOPICS, &[&realm, &user]).await?;
        if topics.is_empty() && channel_names.is_empty() {
            continue;
        }
        let mut conversations = Vec::new();
        for topic in topics {
            let stream: i64 = topic.try_get("stream")?;
            let name: &str = topic.try_get("channel")?;
            let subject: &str = topic.try_get("subject")?;
            let slug = encode_channel(stream, name, false);
            let component = encode_hash_component(subject);
            let url = format!("{origin}/#narrow/channel/{slug}");
            let display_topic = if subject.is_empty() {
                "general chat"
            } else {
                subject
            };
            let excerpts: Vec<Excerpt> = serde_json::from_str(topic.try_get("excerpts")?)
                .expect("the topic query generates the excerpt JSON");
            let count = topic.try_get::<_, i64>("length")? - excerpts.len() as i64;
            let participants: Vec<String> = topic.try_get("participants")?;
            let senders = sender_blocks(excerpts, origin, &spoiler_notice);
            conversations.push(json!({
                "participants": participants, "count": count,
                "first_few_messages": {
                    "header": {
                        "plain": format!("#{name} > {display_topic}"),
                        "html": format!("<a href='{url}'>#{}</a> &gt; <a href='{url}/topic/{component}'>{}</a>",
                            escape_html(name), escape_html(display_topic)),
                    },
                    "senders": senders,
                },
            }));
        }
        let context = json!({
            "realm_name": realm_name, "realm_url": origin, "show_message_content": true,
            "new_channels": {"plain": channel_names, "html": channel_links}, "hot_conversations": conversations,
        }).to_string();
        tx.execute(INSERT, &[&realm, &user, &origin, &context, &language])
            .await?;
    }
    Ok(())
}
