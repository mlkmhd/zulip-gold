use std::sync::LazyLock;

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::Serialize;
use serde_json::{Map, Value, json};
use tokio_postgres::{Client, Error, Row};

use crate::{
    markdown_autolinks::default_matcher, markdown_reply_links, markdown_topic_links,
    message_topic::resolution_toggled,
};

use super::{
    form::Form,
    message_access::VISIBLE_MESSAGE,
    own_profile::ProfileReadRehearsal,
    own_profile_presentation::system_bot,
    peer_profile_card::{AvatarInput, AvatarResult, resolve_runtime_avatar},
    scheduled_body::Linkifiers,
};

pub(super) const PATH: &str = "/api/v1/messages/{id}";
pub(super) const SESSION_PATH: &str = "/json/messages/{id}";
pub(super) const FIELDS: &[&str] = &["client", "apply_markdown", "allow_empty_topic_name"];

pub(super) const PAYLOAD: &str = "
    SELECT m.id, m.realm_id, m.sender_id, m.content, m.subject, m.rendered_content,
           m.rendered_content_version, m.last_edit_time IS NOT NULL AS edited, m.edit_history,
           trunc(extract(epoch FROM m.date_sent))::bigint AS timestamp, c.name AS client,
           r.type, r.type_id::bigint, r.id AS recipient_id, s.name AS channel_name,
           sender.email, sender.delivery_email, sender.full_name, sender.realm_id AS sender_realm,
           sender.is_bot AS sender_is_bot,
           sender.avatar_source, sender.avatar_version, sender.email_address_visibility,
           sender_realm.string_id,
           CASE WHEN r.type=2 THEN message_realm.message_edit_history_visibility_policy
                ELSE sender_realm.message_edit_history_visibility_policy
           END AS message_edit_history_visibility_policy,
           COALESCE(viewer.role = 600, false) AS viewer_guest,
           CASE WHEN v.viewer_id IS NULL THEN 1 ELSE usr.flags END::bigint AS flags,
           COALESCE((
               SELECT jsonb_agg(jsonb_build_array(pattern, url_template) ORDER BY \"order\")
               FROM zulip.zerver_realmfilter WHERE realm_id = m.realm_id
                 AND r.type = 2 AND m.subject <> ''
           ), '[]')::text AS linkifiers,
           COALESCE((
               SELECT jsonb_agg(jsonb_build_object(
                   'id', member.id, 'email', member.email, 'full_name', member.full_name,
                   'is_mirror_dummy', member.is_mirror_dummy
               ) ORDER BY member.id)
               FROM zulip.zerver_subscription AS sub
               JOIN zulip.zerver_userprofile AS member ON member.id = sub.user_profile_id
               WHERE r.type = 3 AND sub.recipient_id = r.id
           ), '[]')::text AS participants,
           COALESCE((
               SELECT jsonb_agg(jsonb_build_object(
                   'emoji_name', reaction.emoji_name, 'emoji_code', reaction.emoji_code,
                   'reaction_type', reaction.reaction_type, 'user_id', reaction.user_profile_id
               ) ORDER BY reaction.id)
               FROM zulip.zerver_reaction AS reaction WHERE reaction.message_id = m.id
           ), '[]')::text AS reactions,
           COALESCE((
               SELECT jsonb_agg(jsonb_build_object(
                   'id', submessage.id, 'message_id', submessage.message_id, 'sender_id', submessage.sender_id,
                   'msg_type', submessage.msg_type, 'content', submessage.content
               ) ORDER BY submessage.id)
               FROM zulip.zerver_submessage AS submessage WHERE submessage.message_id = m.id
           ), '[]')::text AS submessages
    FROM visible AS v
    JOIN zulip.zerver_message AS m ON m.id = v.id
    JOIN zulip.zerver_recipient AS r ON r.id = m.recipient_id
    JOIN zulip.zerver_client AS c ON c.id = m.sending_client_id
    JOIN zulip.zerver_userprofile AS sender ON sender.id = m.sender_id
    JOIN zulip.zerver_realm AS sender_realm ON sender_realm.id = sender.realm_id
    JOIN zulip.zerver_realm AS message_realm ON message_realm.id = m.realm_id
    LEFT JOIN zulip.zerver_userprofile AS viewer ON viewer.id = v.viewer_id
    LEFT JOIN zulip.zerver_stream AS s ON r.type = 2 AND s.id = r.type_id
    LEFT JOIN zulip.zerver_usermessage AS usr ON usr.message_id = m.id AND usr.user_profile_id = v.viewer_id";

#[derive(Clone, Copy)]
pub(super) struct Selection {
    pub id: i64,
    rendered: bool,
    empty_topic: bool,
}

#[derive(Serialize)]
pub(super) struct Payload {
    pub message: Value,
    raw_content: String,
}

pub(super) enum Outcome {
    Missing,
    Delegate,
    Present(Payload),
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let location = if browser {
        "@zulip_django_message_read_one_web"
    } else {
        "@zulip_django_message_read_one_api"
    };
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", location)],
    )
        .into_response()
}

impl Selection {
    pub fn for_row(id: i64, rendered: bool, empty_topic: bool) -> Self {
        Self {
            id,
            rendered,
            empty_topic,
        }
    }

    pub fn from_query(id: i64, query: Option<&str>) -> Option<Self> {
        let form = Form::from_query(query).ok()?;
        Some(Self {
            id,
            rendered: form.json_bool("apply_markdown").ok()?.unwrap_or(true),
            empty_topic: form
                .json_bool("allow_empty_topic_name")
                .ok()?
                .unwrap_or(false),
        })
    }

    pub async fn read(
        self,
        database: &Client,
        user: i32,
        realm: i32,
        client: &str,
        avatars: Option<&ProfileReadRehearsal>,
    ) -> Result<Outcome, Error> {
        let Some(avatars) = avatars else {
            return Ok(Outcome::Delegate);
        };
        static SQL: LazyLock<String> = LazyLock::new(|| format!("{VISIBLE_MESSAGE}{PAYLOAD}"));
        let Some(row) = database
            .query_opt(SQL.as_str(), &[&user, &realm, &self.id])
            .await?
        else {
            return Ok(Outcome::Missing);
        };
        self.format_row(&row, realm, client, avatars, true)
    }

    pub fn format_row(
        self,
        row: &Row,
        realm: i32,
        client: &str,
        avatars: &ProfileReadRehearsal,
        client_gravatar: bool,
    ) -> Result<Outcome, Error> {
        let sender: i32 = row.try_get("sender_id")?;
        let sender_realm: i32 = row.try_get("sender_realm")?;
        let version = row.try_get::<_, Option<i32>>("rendered_content_version")?;
        let message_type = row.try_get::<_, i16>("type")?;
        let email: &str = row.try_get("email")?;
        let system_message = matches!(message_type, 2 | 3)
            && row.try_get::<_, bool>("sender_is_bot")?
            && row.try_get::<_, &str>("string_id")? == "zulipinternal"
            && system_bot(email, &avatars.system_bot_emails);
        if (sender_realm != realm && !system_message)
            || row.try_get::<_, i32>("realm_id")? != realm
            || row.try_get::<_, bool>("viewer_guest")?
            || version.is_none_or(|version| version < 1)
        {
            return Ok(Outcome::Delegate);
        }
        let Some(rendered): Option<&str> = row.try_get("rendered_content")? else {
            return Ok(Outcome::Delegate);
        };
        let raw: String = row.try_get("content")?;
        let sender_name: &str = row.try_get("full_name")?;
        let type_id: i64 = row.try_get("type_id")?;
        let recipient_id: i32 = row.try_get("recipient_id")?;
        let (kind, topic, recipients, links) = match message_type {
            2 => {
                let Some(channel): Option<&str> = row.try_get("channel_name")? else {
                    return Ok(Outcome::Delegate);
                };
                let topic: &str = row.try_get("subject")?;
                let links = if topic.is_empty() {
                    Vec::new()
                } else {
                    let rows: Vec<(String, String)> =
                        serde_json::from_str(row.try_get("linkifiers")?)
                            .expect("database formatted linkifiers");
                    let Some(links) = topic_links(topic, &rows) else {
                        return Ok(Outcome::Delegate);
                    };
                    links
                        .into_iter()
                        .map(|(url, text)| json!({"url": url, "text": text}))
                        .collect()
                };
                (
                    "stream",
                    if topic.is_empty() && !self.empty_topic {
                        "general chat"
                    } else {
                        topic
                    },
                    json!(channel),
                    links,
                )
            }
            3 => {
                let people: Vec<Value> = serde_json::from_str(row.try_get("participants")?)
                    .expect("database formatted participants");
                if people.is_empty() {
                    return Ok(Outcome::Delegate);
                }
                if let [only] = people.as_slice()
                    && only["id"] != sender
                {
                    // This is a legacy DM shape with recipient-only membership. Django
                    // uses email ordering for the extra sender in that case.
                    return Ok(Outcome::Delegate);
                }
                ("private", "", json!(people), Vec::new())
            }
            _ => return Ok(Outcome::Delegate),
        };
        let avatar_input = AvatarInput {
            id: sender,
            realm: sender_realm,
            source: row.try_get("avatar_source")?,
            version: row.try_get("avatar_version")?,
            delivery_email: row.try_get("delivery_email")?,
            may_use_client_gravatar: client_gravatar
                && row.try_get::<_, i16>("email_address_visibility")? == 1,
        };
        let avatar = match resolve_runtime_avatar(avatar_input, avatars) {
            Some(AvatarResult::ClientGravatar) => None,
            Some(AvatarResult::ServerUrl(url)) => Some(url),
            None => return Ok(Outcome::Delegate),
        };
        let plain_reply_links = markdown_reply_links::is_mobile_client(client.as_bytes());
        let shown = if self.rendered {
            if plain_reply_links {
                render_plain_reply_links(rendered)
            } else {
                rendered.to_owned()
            }
        } else {
            raw.clone()
        };
        let reactions: Value =
            serde_json::from_str(row.try_get("reactions")?).expect("database formatted reactions");
        let submessages: Value = serde_json::from_str(row.try_get("submessages")?)
            .expect("database formatted submessages");
        let flags = display_flags(row.try_get("flags")?);
        let mut message = json!({
            "id": self.id, "sender_id": sender, "content": shown, "recipient_id": recipient_id,
            "timestamp": row.try_get::<_, i64>("timestamp")?,
            "client": row.try_get::<_, &str>("client")?, "subject": topic,
            "topic_links": links, "is_me_message": raw.starts_with("/me "),
            "reactions": reactions, "submessages": submessages,
            "flags": flags, "sender_full_name": sender_name, "sender_email": email,
            "sender_realm_str": row.try_get::<_, &str>("string_id")?,
            "display_recipient": recipients, "type": kind, "avatar_url": avatar,
            "content_type": if self.rendered { "text/html" } else { "text/x-markdown" },
        });
        if message_type == 2 {
            message["stream_id"] = json!(type_id);
        }
        if row.try_get::<_, bool>("edited")? {
            let history: Option<&str> = row.try_get("edit_history")?;
            let policy: i16 = row.try_get("message_edit_history_visibility_policy")?;
            if history
                .and_then(|history| {
                    apply_edit_history(
                        &mut message,
                        history,
                        policy,
                        self.empty_topic,
                        plain_reply_links,
                    )
                })
                .is_none()
            {
                return Ok(Outcome::Delegate);
            }
        }
        Ok(Outcome::Present(Payload {
            message,
            raw_content: raw,
        }))
    }
}

fn render_plain_reply_links(html: &str) -> String {
    String::from_utf8_lossy(&markdown_reply_links::render(html.as_bytes())).into_owned()
}

fn apply_edit_history(
    message: &mut Value,
    history: &str,
    policy: i16,
    empty_topic: bool,
    plain_reply_links: bool,
) -> Option<()> {
    const MOVE_FIELDS: &[&str] = &[
        "timestamp",
        "user_id",
        "topic",
        "prev_topic",
        "stream",
        "prev_stream",
    ];
    const MAX_TOPIC_LENGTH: i128 = 60;
    let mut edits = serde_json::from_str::<Vec<Map<String, Value>>>(history).ok()?;
    let mut moved = 0;
    let mut edited = 0;
    for edit in &edits {
        let moves_stream = edit.contains_key("prev_stream");
        let moves_topic = if moves_stream {
            false
        } else if let Some(previous) = edit.get("prev_topic") {
            let previous = previous.as_str()?;
            let topic = edit.get("topic")?.as_str()?;
            !resolution_toggled(
                topic.as_bytes(),
                previous.as_bytes(),
                previous.chars().count() as i128,
                MAX_TOPIC_LENGTH,
            )
        } else {
            false
        };
        if moves_stream || moves_topic {
            moved = moved.max(edit.get("timestamp")?.as_i64()?);
        }
        if edit.contains_key("prev_content") {
            edited = edited.max(edit.get("timestamp")?.as_i64()?);
        }
    }
    if moved > 0 {
        message["last_moved_timestamp"] = json!(moved);
    }
    if edited > 0 {
        message["last_edit_timestamp"] = json!(edited);
    }

    match policy {
        1 => {}
        2 => {
            edits.retain(|edit| {
                !edit.contains_key("prev_content")
                    || edit.contains_key("prev_topic")
                    || edit.contains_key("prev_stream")
            });
            for edit in &mut edits {
                edit.retain(|key, _| MOVE_FIELDS.contains(&key.as_str()));
            }
        }
        3 => return Some(()),
        _ => return None,
    }
    for edit in &mut edits {
        edit.remove("prev_rendered_content_version");
        if !empty_topic {
            for field in ["prev_topic", "topic"] {
                if let Some(value) = edit.get_mut(field)
                    && value.as_str() == Some("")
                {
                    *value = json!("general chat");
                }
            }
        }
        if plain_reply_links
            && let Some(value) = edit.get_mut("prev_rendered_content")
            && let Some(html) = value.as_str()
        {
            *value = json!(render_plain_reply_links(html));
        }
    }
    message["edit_history"] = json!(edits);
    Some(())
}

pub(super) fn topic_links(
    topic: &str,
    rows: &[(String, String)],
) -> Option<Vec<markdown_topic_links::Payload>> {
    // File-link support is configurable in Django.
    if topic
        .as_bytes()
        .windows(5)
        .any(|part| part.eq_ignore_ascii_case(b"file:"))
    {
        return None;
    }
    let mut linkifiers = Linkifiers::default();
    for (pattern, template) in rows {
        linkifiers.add(pattern, template);
    }
    let mut candidates = linkifiers.topic_candidates(topic)?;
    candidates.extend(markdown_topic_links::raw_candidates(
        default_matcher()?,
        topic,
    )?);
    markdown_topic_links::select(candidates)
}

pub(super) fn display_flags(bits: Option<i64>) -> Vec<&'static str> {
    let Some(bits) = bits else {
        return vec!["read", "historical"];
    };
    let names = [
        "read",
        "starred",
        "collapsed",
        "mentioned",
        "stream_wildcard_mentioned",
        "topic_wildcard_mentioned",
        "group_mentioned",
        "force_expand",
        "force_collapse",
        "has_alert_word",
        "historical",
        "",
        "",
        "hide_link_previews",
    ];
    let mut flags: Vec<_> = names
        .into_iter()
        .enumerate()
        .filter_map(|(index, name)| (!name.is_empty() && bits & (1 << index) != 0).then_some(name))
        .collect();
    if bits & ((1 << 4) | (1 << 5)) != 0 {
        flags.push("wildcard_mentioned");
    }
    flags
}
