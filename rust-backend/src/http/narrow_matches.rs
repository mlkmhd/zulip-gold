use std::fmt::Write;

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use tokio_postgres::{Client, Error, types::ToSql};

use crate::{draft_text::is_python_whitespace, markdown_reply_links};

use super::{form::Form, message_access::VISIBLE_MESSAGES};

pub(super) const PATH: &str = "/api/v1/messages/matches_narrow";
pub(super) const SESSION_PATH: &str = "/json/messages/matches_narrow";
pub(super) const FIELDS: &[&str] = &["client", "msg_ids", "narrow"];

#[derive(Deserialize)]
#[serde(untagged)]
pub(super) enum Term {
    Object {
        operator: String,
        operand: Value,
        #[serde(default)]
        negated: bool,
    },
    Legacy([String; 2]),
}

impl Term {
    pub fn operator(&self) -> &str {
        match self {
            Self::Object { operator, .. } => operator,
            Self::Legacy([operator, _]) => operator,
        }
    }

    pub fn into_parts(self) -> (String, Value, bool) {
        match self {
            Self::Object {
                operator,
                operand,
                negated,
            } => (operator, operand, negated),
            Self::Legacy([operator, operand]) => (operator, Value::String(operand), false),
        }
    }
}

enum Condition {
    MessageId(i32),
    ChannelId(i64),
    ChannelName(String),
    Recipient(i32),
    Topic(String),
    Sender(i32),
    Flag { mask: i64, present: bool },
    Resolved,
    Followed,
    Type(ChannelType),
    Attachment,
    Image,
    Link,
    Reaction,
}

enum ChannelType {
    Public,
    WebPublic,
    Archived,
}

pub(super) struct Selection {
    ids: Vec<i32>,
    terms: Vec<(bool, Condition)>,
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let location = if browser {
        "@zulip_django_message_matches_web"
    } else {
        "@zulip_django_message_matches_api"
    };
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", location)],
    )
        .into_response()
}

impl Selection {
    pub fn from_query(query: Option<&str>) -> Option<Self> {
        let form = Form::from_query(query).ok()?;
        let ids = serde_json::from_str::<Vec<i32>>(form.value("msg_ids")?).ok()?;
        let input = serde_json::from_str::<Vec<Term>>(form.value("narrow")?).ok()?;
        // Reserve room for the actor, realm and ID array in PostgreSQL's bind message.
        if input.len() > usize::from(u16::MAX) - 3 {
            return None;
        }
        let mut terms = Vec::new();
        let mut seen_topic = false;
        let mut channel_query = false;
        let mut direct_query = false;
        for term in input {
            let (operator, operand, negative) = term.into_parts();
            let condition = match operator.as_str() {
                "channel" | "stream" => {
                    channel_query |= !negative;
                    match operand {
                        Value::String(name) if !name.contains('\0') => Condition::ChannelName(name),
                        Value::Number(id) => Condition::ChannelId(id.as_i64()?),
                        _ => return None,
                    }
                }
                "channels" | "streams" => {
                    channel_query |= !negative;
                    Condition::Type(match operand.as_str()? {
                        "public" => ChannelType::Public,
                        "web-public" => ChannelType::WebPublic,
                        "archived" => ChannelType::Archived,
                        _ => return None,
                    })
                }
                "topic" => {
                    channel_query |= !negative;
                    let mut topic = operand.as_str()?;
                    if topic.contains('\0') {
                        return None;
                    }
                    if !seen_topic && topic == "general chat" {
                        topic = "";
                    }
                    seen_topic = true;
                    Condition::Topic(topic.to_owned())
                }
                "sender" => Condition::Sender(i32::try_from(operand.as_i64()?).ok()?),
                "id" => {
                    let id = if let Some(text) = operand.as_str() {
                        if !text.bytes().all(|byte| byte.is_ascii_digit()) {
                            return None;
                        }
                        text.parse::<i32>().ok()?
                    } else {
                        i32::try_from(operand.as_i64()?).ok()?
                    };
                    if id < 0 {
                        return None;
                    }
                    Condition::MessageId(id)
                }
                "has" => match operand.as_str()? {
                    "attachment" => Condition::Attachment,
                    "image" => Condition::Image,
                    "link" => Condition::Link,
                    "reaction" => Condition::Reaction,
                    _ => return None,
                },
                "is" => match operand.as_str()? {
                    "dm" | "private" => {
                        channel_query |= negative;
                        direct_query |= !negative;
                        Condition::Flag {
                            mask: 1 << 11,
                            present: true,
                        }
                    }
                    "starred" => Condition::Flag {
                        mask: 1 << 1,
                        present: true,
                    },
                    "unread" => Condition::Flag {
                        mask: 1,
                        present: false,
                    },
                    "mentioned" => Condition::Flag {
                        mask: 0b1111000,
                        present: true,
                    },
                    "alerted" => Condition::Flag {
                        mask: 1 << 9,
                        present: true,
                    },
                    "resolved" => Condition::Resolved,
                    "followed" => Condition::Followed,
                    _ => return None,
                },
                "near" if operand.is_string() => continue,
                "in" if operand.as_str() == Some("all") => continue,
                _ => return None,
            };
            terms.push((negative, condition));
        }
        if channel_query && direct_query {
            return None;
        }
        Some(Self { ids, terms })
    }

    pub async fn read(
        mut self,
        database: &Client,
        user: i32,
        realm: i32,
        client: &str,
    ) -> Result<Option<Map<String, Value>>, Error> {
        for (_, term) in &mut self.terms {
            match term {
                Condition::ChannelId(id) => {
                    let Some(row) = database.query_opt(
                        "SELECT recipient_id FROM zulip.zerver_stream WHERE realm_id = $1 AND id = $2",
                        &[&realm, &*id],
                    ).await? else {
                        return Ok(None);
                    };
                    *term = Condition::Recipient(row.try_get(0)?);
                }
                Condition::ChannelName(name) => {
                    let name = name.trim_matches(is_python_whitespace);
                    let Some(row) = database
                        .query_opt(
                            "SELECT recipient_id FROM zulip.zerver_stream
                         WHERE realm_id = $1 AND upper(name::text) = upper($2::text)",
                            &[&realm, &name],
                        )
                        .await?
                    else {
                        return Ok(None);
                    };
                    *term = Condition::Recipient(row.try_get(0)?);
                }
                Condition::Sender(sender) => {
                    let found: bool = database.query_one(
                        "SELECT EXISTS(SELECT 1 FROM zulip.zerver_userprofile WHERE realm_id = $1 AND id = $2)",
                        &[&realm, &*sender],
                    ).await?.try_get(0)?;
                    if !found {
                        return Ok(None);
                    }
                }
                _ => {}
            }
        }
        let mut sql = format!(
            "{VISIBLE_MESSAGES}
            SELECT m.id, m.rendered_content, zulip.escape_html(m.subject) AS escaped_topic
            FROM visible JOIN zulip.zerver_message AS m ON m.id = visible.id
            JOIN zulip.zerver_usermessage AS own ON own.message_id = m.id AND own.user_profile_id = $1
            JOIN zulip.zerver_realm AS realm ON realm.id = $2
            LEFT JOIN zulip.zerver_stream AS s ON s.recipient_id = m.recipient_id
            WHERE m.id >= realm.first_visible_message_id"
        );
        let mut parameters: Vec<&(dyn ToSql + Sync)> = vec![&user, &realm, &self.ids];
        for (negative, condition) in &self.terms {
            sql.push_str(if *negative { " AND NOT (" } else { " AND (" });
            condition.append(&mut sql, &mut parameters);
            sql.push(')');
        }
        let mut messages = Map::new();
        let mobile = markdown_reply_links::is_mobile_client(client.as_bytes());
        for row in database.query(&sql, &parameters).await? {
            let id: i32 = row.try_get("id")?;
            let Some(html): Option<&str> = row.try_get("rendered_content")? else {
                return Ok(None);
            };
            let topic: &str = row.try_get("escaped_topic")?;
            let content = if mobile {
                String::from_utf8_lossy(&markdown_reply_links::render(html.as_bytes())).into_owned()
            } else {
                html.to_owned()
            };
            messages.insert(
                id.to_string(),
                json!({"match_content": content, "match_subject": topic}),
            );
        }
        Ok(Some(messages))
    }
}

impl Condition {
    fn append<'a>(&'a self, sql: &mut String, parameters: &mut Vec<&'a (dyn ToSql + Sync)>) {
        let placeholder = parameters.len() + 1;
        match self {
            Self::MessageId(id) => {
                parameters.push(id);
                write!(sql, "m.id = ${placeholder}").expect("write SQL string");
            }
            Self::Recipient(id) => {
                parameters.push(id);
                write!(sql, "m.recipient_id = ${placeholder}").expect("write SQL string");
            }
            Self::Topic(topic) => {
                parameters.push(topic);
                write!(sql, "m.is_channel_message AND upper(m.subject::text) = upper(${placeholder}::text)").expect("write SQL string");
            }
            Self::Sender(id) => {
                parameters.push(id);
                write!(sql, "m.sender_id = ${placeholder}").expect("write SQL string");
            }
            Self::Flag { mask, present } => {
                parameters.push(mask);
                let operator = if *present { "<>" } else { "=" };
                write!(sql, "(own.flags & ${placeholder}::bigint) {operator} 0").expect("write SQL string");
            }
            Self::Resolved => sql.push_str("m.is_channel_message AND m.subject LIKE '✔ %'"),
            Self::Followed => sql.push_str(
                "EXISTS (SELECT 1 FROM zulip.zerver_usertopic AS topic
                         WHERE topic.user_profile_id = $1 AND topic.recipient_id = m.recipient_id
                           AND topic.visibility_policy = 3 AND upper(topic.topic_name::text) = upper(m.subject::text))",
            ),
            Self::Type(ChannelType::Public) => sql.push_str(
                "COALESCE(s.realm_id = $2 AND NOT s.invite_only AND s.history_public_to_subscribers, false)",
            ),
            Self::Type(ChannelType::WebPublic) => sql.push_str(
                "COALESCE(s.realm_id = $2 AND NOT s.invite_only AND s.history_public_to_subscribers AND s.is_web_public, false)",
            ),
            Self::Type(ChannelType::Archived) => sql.push_str("COALESCE(s.realm_id = $2 AND s.deactivated, false)"),
            Self::Attachment => sql.push_str("m.has_attachment"),
            Self::Image => sql.push_str("m.has_image"),
            Self::Link => sql.push_str("m.has_link"),
            Self::Reaction => sql.push_str("EXISTS (SELECT 1 FROM zulip.zerver_reaction WHERE message_id = m.id)"),
            Self::ChannelName(_) | Self::ChannelId(_) => unreachable!("channel names are resolved before SQL is built"),
        }
    }
}
