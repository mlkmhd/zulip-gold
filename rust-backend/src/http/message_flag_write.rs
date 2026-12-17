use std::collections::{BTreeMap, BTreeSet};

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::json;
use tokio_postgres::{Error, Transaction};

use super::{
    form::Form,
    message_access::VISIBLE_MESSAGES,
    message_read_write::{self, Delivery},
};

pub(super) const PATH: &str = "/api/v1/messages/flags";
pub(super) const SESSION_PATH: &str = "/json/messages/flags";
pub(super) const FIELDS: &[&str] = &["client", "flag", "messages", "op"];
const READ_HISTORY: i64 = 1 | (1 << 10);

pub(super) struct Change {
    flag: &'static str,
    mask: i64,
    add: bool,
    pub requested: Vec<i32>,
}

pub(super) enum Outcome {
    InvalidMessage,
    Updated(Delivery),
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let location = if browser {
        "@zulip_django_message_flags_web"
    } else {
        "@zulip_django_message_flags_api"
    };
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", location)],
    )
        .into_response()
}

impl Change {
    pub fn from_form(form: &Form, read_enabled: bool) -> Option<Self> {
        if form.post_value("method").is_some() {
            return None;
        }
        let add = match form.value("op")? {
            "add" => true,
            "remove" => false,
            _ => return None,
        };
        let (flag, mask) = match form.value("flag")? {
            "read" if read_enabled && add => ("read", 1),
            "starred" => ("starred", 1 << 1),
            "collapsed" => ("collapsed", 1 << 2),
            "hide_link_previews" => ("hide_link_previews", 1 << 13),
            _ => return None,
        };
        let requested = serde_json::from_str::<Vec<i32>>(form.value("messages")?).ok()?;
        Some(Self {
            flag,
            mask,
            add,
            requested,
        })
    }

    pub async fn apply(
        &self,
        transaction: &Transaction<'_>,
        user: i32,
        realm: i32,
    ) -> Result<Outcome, Error> {
        let rows = transaction
            .query(
                "SELECT message_id, flags::bigint FROM zulip.zerver_usermessage
             WHERE user_profile_id = $1 AND message_id = ANY($2)
             ORDER BY message_id FOR NO KEY UPDATE",
                &[&user, &self.requested],
            )
            .await?;
        let flags = rows
            .iter()
            .map(|row| Ok((row.try_get::<_, i32>(0)?, row.try_get::<_, i64>(1)?)))
            .collect::<Result<BTreeMap<_, _>, Error>>()?;
        let messages: Vec<_> = self
            .requested
            .iter()
            .copied()
            .filter(|id| {
                let value = flags.get(id).copied().unwrap_or(READ_HISTORY);
                (value & self.mask != 0) != self.add
            })
            .collect();
        if self.flag == "read" {
            return Ok(Outcome::Updated(
                message_read_write::mark_read(transaction, user, realm, &messages).await?,
            ));
        }
        let absent = messages
            .iter()
            .copied()
            .filter(|id| !flags.contains_key(id))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>();
        if !absent.is_empty() {
            let query = format!("{VISIBLE_MESSAGES} SELECT count(*) FROM visible");
            let visible: i64 = transaction
                .query_one(&query, &[&user, &realm, &absent])
                .await?
                .try_get(0)?;
            if visible != absent.len() as i64 {
                return Ok(Outcome::InvalidMessage);
            }
            transaction.execute(
                "INSERT INTO zulip.zerver_usermessage AS present (user_profile_id, message_id, flags)
                 SELECT $1, id, $3::bigint | $4::bigint FROM unnest($2::integer[]) AS wanted(id)
                 ORDER BY id
                 ON CONFLICT (user_profile_id, message_id) DO UPDATE
                 SET flags = present.flags | $4::bigint",
                &[&user, &absent, &READ_HISTORY, &self.mask],
            ).await?;
        }
        let existing = messages
            .iter()
            .copied()
            .filter(|id| flags.contains_key(id))
            .collect::<Vec<_>>();
        if !existing.is_empty() {
            let query = if self.add {
                "UPDATE zulip.zerver_usermessage SET flags = flags | $3::bigint
                 WHERE user_profile_id = $1 AND message_id = ANY($2)"
            } else {
                "UPDATE zulip.zerver_usermessage SET flags = flags & ~$3::bigint
                 WHERE user_profile_id = $1 AND message_id = ANY($2)"
            };
            transaction
                .execute(query, &[&user, &existing, &self.mask])
                .await?;
        }
        let op = if self.add { "add" } else { "remove" };
        Ok(Outcome::Updated(Delivery {
            event: json!({
                "type": "update_message_flags", "op": op, "operation": op,
                "flag": self.flag, "messages": messages, "all": false,
            }),
            push_message_ids: Vec::new(),
        }))
    }
}
