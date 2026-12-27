use std::sync::LazyLock;

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use tokio_postgres::{Client, Error, Row};

use super::{form::Form, message_access::VISIBLE_MESSAGE};
use crate::markdown_reply_links;

pub(super) const PATH: &str = "/api/v1/messages/{id}/history";
pub(super) const SESSION_PATH: &str = "/json/messages/{id}/history";
pub(super) const EMPTY_TOPIC: &str = "allow_empty_topic_name";

const HISTORY: &str = "
    SELECT realm.message_edit_history_visibility_policy AS policy, m.id::bigint AS id,
           m.sender_id, m.subject, m.edit_history, m.content, m.rendered_content,
           m.is_channel_message, recipient.type AS recipient_type,
           trunc(extract(epoch FROM m.date_sent)::double precision)::bigint AS published,
           trunc(extract(epoch FROM m.last_edit_time)::double precision)::bigint AS edited
    FROM zulip.zerver_realm AS realm
    LEFT JOIN visible ON true
    LEFT JOIN zulip.zerver_message AS m ON m.id = visible.id
    LEFT JOIN zulip.zerver_recipient AS recipient ON recipient.id = m.recipient_id
    WHERE realm.id = $2
";

pub(super) enum Outcome {
    Missing,
    Disabled,
    Delegate,
    History(Vec<Value>),
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let location = if browser {
        "@zulip_django_message_history_web"
    } else {
        "@zulip_django_message_history_api"
    };
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", location)],
    )
        .into_response()
}

pub(super) fn allow_empty_topic(form: &Form) -> Option<bool> {
    form.json_bool(EMPTY_TOPIC)
        .ok()
        .map(|value| value.unwrap_or(false))
}

pub(super) async fn read(
    database: &Client,
    viewer: i32,
    realm: i32,
    message: Option<i64>,
    allow_empty: bool,
    client_name: &str,
    native_diff: bool,
) -> Result<Outcome, Error> {
    static SQL: LazyLock<String> = LazyLock::new(|| format!("{VISIBLE_MESSAGE}{HISTORY}"));
    let row = database
        .query_opt(SQL.as_str(), &[&viewer, &realm, &message])
        .await?;
    let Some(row) = row else {
        return Ok(Outcome::Missing);
    };
    let policy: i16 = row.try_get("policy")?;
    if policy == 3 {
        return Ok(Outcome::Disabled);
    }
    if row.try_get::<_, Option<i64>>("id")?.is_none() {
        return Ok(Outcome::Missing);
    }
    if !matches!(policy, 1 | 2) {
        return Ok(Outcome::Delegate);
    }
    if row.try_get::<_, bool>("is_channel_message")?
        != (row.try_get::<_, i16>("recipient_type")? == 2)
    {
        return Ok(Outcome::Delegate);
    }
    let outcome = format_history(&row, policy == 2, allow_empty, client_name, native_diff)?
        .map_or(Outcome::Delegate, Outcome::History);
    Ok(outcome)
}

fn format_history(
    row: &Row,
    moves_only: bool,
    allow_empty: bool,
    client_name: &str,
    native_diff: bool,
) -> Result<Option<Vec<Value>>, Error> {
    let channel: bool = row.try_get("is_channel_message")?;
    let mut topic = if channel {
        row.try_get::<_, &str>("subject")?
    } else {
        ""
    };
    let normalize = |value: &str| channel && value.is_empty() && !allow_empty;
    if normalize(topic) {
        topic = "general chat";
    }
    let raw = row.try_get::<_, Option<&str>>("edit_history")?;
    let Ok(history) = serde_json::from_str::<Vec<Value>>(raw.unwrap_or("[]")) else {
        return Ok(None);
    };
    if let Some(first) = history.first()
        && row.try_get::<_, Option<i64>>("edited")?
            != first.get("timestamp").and_then(Value::as_i64)
    {
        return Ok(None);
    }
    let mut content = row.try_get::<_, &str>("content")?;
    let render = |html: &str| {
        if markdown_reply_links::is_mobile_client(client_name.as_bytes()) {
            String::from_utf8_lossy(&markdown_reply_links::render(html.as_bytes())).into_owned()
        } else {
            html.to_owned()
        }
    };
    let mut rendered = row
        .try_get::<_, Option<&str>>("rendered_content")?
        .map(render);
    let fields = |topic, timestamp, user, content: &str, rendered: Option<&str>| {
        let mut entry = json!({"timestamp": timestamp, "user_id": user, "topic": topic});
        if !moves_only {
            entry["content"] = json!(content);
            entry["rendered_content"] = json!(rendered);
        }
        entry
    };
    let mut entries = Vec::with_capacity(history.len() + 1);
    for edit in &history {
        let Some(timestamp) = edit.get("timestamp").and_then(Value::as_i64) else {
            return Ok(None);
        };
        let Some(user) = edit.get("user_id").filter(|id| id.is_null() || id.is_i64()) else {
            return Ok(None);
        };
        let mut entry = fields(topic, timestamp, user.clone(), content, rendered.as_deref());
        if let Some(previous) = edit.get("prev_topic") {
            let Some(name) = previous.as_str() else {
                return Ok(None);
            };
            topic = if normalize(name) {
                "general chat"
            } else {
                name
            };
            entry["prev_topic"] = json!(topic);
        }
        if let Some(previous) = edit.get("prev_stream") {
            let Some((old, new)) = previous
                .as_i64()
                .zip(edit.get("stream").and_then(Value::as_i64))
            else {
                return Ok(None);
            };
            entry["prev_stream"] = json!(old);
            entry["stream"] = json!(new);
        }
        if let Some(previous_content) = edit.get("prev_content") {
            if !moves_only && !native_diff {
                return Ok(None);
            }
            let Some((previous_content, previous_rendered)) = previous_content
                .as_str()
                .zip(edit.get("prev_rendered_content").and_then(Value::as_str))
            else {
                return Ok(None);
            };
            let Some(current_rendered) = rendered.as_deref() else {
                return Ok(None);
            };
            let previous_rendered = render(previous_rendered);
            if !moves_only {
                entry["prev_content"] = json!(previous_content);
                entry["content_html_diff"] =
                    json!(native_edit_diff(&previous_rendered, current_rendered));
                entry["prev_rendered_content"] = json!(previous_rendered);
            } else if edit.get("prev_topic").is_none() && edit.get("prev_stream").is_none() {
                content = previous_content;
                rendered = Some(previous_rendered);
                continue;
            }
            content = previous_content;
            rendered = Some(previous_rendered);
        }
        entries.push(entry);
    }
    entries.push(fields(
        topic,
        row.try_get("published")?,
        json!(row.try_get::<_, i32>("sender_id")?),
        content,
        rendered.as_deref(),
    ));
    entries.reverse();
    Ok(Some(entries))
}

fn native_edit_diff(previous: &str, current: &str) -> String {
    if previous == current {
        return "<div></div>".to_owned();
    }
    fn plain_paragraph(html: &str) -> Option<&str> {
        html.strip_prefix("<p>")
            .and_then(|body| body.strip_suffix("</p>"))
            .filter(|body| !body.contains('<'))
    }
    if let Some((previous, current)) = plain_paragraph(previous).zip(plain_paragraph(current)) {
        let previous: Vec<_> = previous.split_whitespace().collect();
        let current: Vec<_> = current.split_whitespace().collect();
        let prefix = previous
            .iter()
            .zip(&current)
            .take_while(|(old, new)| old == new)
            .count();
        let suffix = previous[prefix..]
            .iter()
            .rev()
            .zip(current[prefix..].iter().rev())
            .take_while(|(old, new)| old == new)
            .count();
        let inserted = current[prefix..current.len() - suffix].join(" ");
        let deleted = previous[prefix..previous.len() - suffix].join(" ");
        let mut fragments = Vec::with_capacity(4);
        if prefix != 0 {
            fragments.push(current[..prefix].join(" "));
        }
        if !inserted.is_empty() {
            fragments.push(format!(
                r#"<span class="highlight_text_inserted">{inserted}</span>"#
            ));
        }
        if !deleted.is_empty() {
            fragments.push(format!(
                r#"<span class="highlight_text_deleted">{deleted}</span>"#
            ));
        }
        if suffix != 0 {
            fragments.push(current[current.len() - suffix..].join(" "));
        }
        if !fragments.is_empty() {
            return format!("<div><p>{}</p></div>", fragments.join(" "));
        }
    }

    // Keep block elements intact in rich content such as lists or quotes.
    format!(
        r#"<div><div class="highlight_text_inserted">{current}</div><div class="highlight_text_deleted">{previous}</div></div>"#
    )
}

#[cfg(test)]
mod tests {
    use super::native_edit_diff;

    #[test]
    fn native_edit_diff_marks_the_changed_words() {
        assert_eq!(
            native_edit_diff("<p>Hello old world</p>", "<p>Hello new world</p>"),
            r#"<div><p>Hello <span class="highlight_text_inserted">new</span> <span class="highlight_text_deleted">old</span> world</p></div>"#,
        );
        assert_eq!(
            native_edit_diff("<p>Same</p>", "<p>Same</p>"),
            "<div></div>"
        );
    }

    #[test]
    fn native_edit_diff_keeps_rich_content_block_markup() {
        let diff = native_edit_diff("<p><em>Before</em></p>", "<p><strong>After</strong></p>");
        assert!(diff.contains(
            r#"<div class="highlight_text_inserted"><p><strong>After</strong></p></div>"#
        ));
        assert!(
            diff.contains(r#"<div class="highlight_text_deleted"><p><em>Before</em></p></div>"#)
        );
    }
}
