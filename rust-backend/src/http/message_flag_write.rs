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
    message_unread_details,
    scheduled_recipients::set_order,
    unicode_lowercase::UnicodeLowercase,
};

pub(super) const PATH: &str = "/api/v1/messages/flags";
pub(super) const SESSION_PATH: &str = "/json/messages/flags";
pub(super) const FIELDS: &[&str] = &["client", "flag", "messages", "op"];
pub(super) const NARROW_PATH: &str = "/api/v1/messages/flags/narrow";
pub(super) const SESSION_NARROW_PATH: &str = "/json/messages/flags/narrow";
pub(super) const NARROW_FIELDS: &[&str] = &[
    "client",
    "flag",
    "op",
    "anchor",
    "include_anchor",
    "narrow",
    "num_before",
    "num_after",
];
const READ_HISTORY: i64 = 1 | (1 << 10);

#[derive(Clone)]
pub(super) struct Change {
    flag: &'static str,
    mask: i64,
    add: bool,
    pub requested: Vec<i32>,
}

pub(super) enum Outcome {
    InvalidMessage,
    Updated(Delivery, Vec<i32>, usize),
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
    pub fn from_form(form: &Form, read_enabled: bool, unread_enabled: bool) -> Option<Self> {
        let messages = serde_json::from_str::<Vec<i32>>(form.value("messages")?).ok()?;
        Self::from_messages(form, messages, read_enabled, unread_enabled)
    }

    pub fn from_messages(
        form: &Form,
        requested: Vec<i32>,
        read_enabled: bool,
        unread_enabled: bool,
    ) -> Option<Self> {
        if form.post_value("method").is_some() {
            return None;
        }
        let add = match form.value("op")? {
            "add" => true,
            "remove" => false,
            _ => return None,
        };
        let (flag, mask) = match form.value("flag")? {
            "read" if (add && read_enabled) || (!add && unread_enabled) => ("read", 1),
            "starred" => ("starred", 1 << 1),
            "collapsed" => ("collapsed", 1 << 2),
            "hide_link_previews" => ("hide_link_previews", 1 << 13),
            _ => return None,
        };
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
        lowercase: Option<&UnicodeLowercase>,
    ) -> Result<Outcome, Error> {
        let removing_read = self.flag == "read" && !self.add;
        let (ignored, ignored_channels) = if removing_read {
            self.unsubscribed(transaction, user).await?
        } else {
            (BTreeSet::new(), Vec::new())
        };
        let subscribed = (!ignored.is_empty()).then(|| {
            self.requested
                .iter()
                .copied()
                .filter(|id| !ignored.contains(id))
                .collect::<Vec<_>>()
        });
        let requested = subscribed.as_deref().unwrap_or(&self.requested);
        let rows = transaction
            .query(
                "SELECT message_id, flags::bigint FROM zulip.zerver_usermessage
             WHERE user_profile_id = $1 AND message_id = ANY($2)
             ORDER BY message_id FOR NO KEY UPDATE",
                &[&user, &requested],
            )
            .await?;
        let flags = rows
            .iter()
            .map(|row| Ok((row.try_get::<_, i32>(0)?, row.try_get::<_, i64>(1)?)))
            .collect::<Result<BTreeMap<_, _>, Error>>()?;
        let messages: Vec<_> = requested
            .iter()
            .copied()
            .filter(|id| {
                let value = flags.get(id).copied().unwrap_or(READ_HISTORY);
                (value & self.mask != 0) != self.add
            })
            .collect();
        let count = messages.len();
        if self.flag == "read" && self.add {
            return Ok(Outcome::Updated(
                message_read_write::mark_read(transaction, user, realm, &messages).await?,
                ignored_channels,
                count,
            ));
        }
        let (set, clear) = if self.add {
            (self.mask, 0)
        } else {
            (0, self.mask)
        };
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
                 SELECT $1, id, ($3::bigint | $4::bigint) & ~$5::bigint
                 FROM unnest($2::integer[]) AS wanted(id)
                 ORDER BY id
                 ON CONFLICT (user_profile_id, message_id) DO UPDATE
                 SET flags = (present.flags | $4::bigint) & ~$5::bigint",
                &[&user, &absent, &READ_HISTORY, &set, &clear],
            ).await?;
        }
        let existing = messages
            .iter()
            .copied()
            .filter(|id| flags.contains_key(id))
            .collect::<Vec<_>>();
        if !existing.is_empty() {
            transaction
                .execute(
                    "UPDATE zulip.zerver_usermessage SET flags = (flags | $3::bigint) & ~$4::bigint
                    WHERE user_profile_id = $1 AND message_id = ANY($2)",
                    &[&user, &existing, &set, &clear],
                )
                .await?;
        }
        let op = if self.add { "add" } else { "remove" };
        let mut event = json!({
            "type": "update_message_flags", "op": op, "operation": op,
            "flag": self.flag, "messages": messages, "all": false,
        });
        if removing_read {
            let lowercase = lowercase.expect("unread topic comparisons configured");
            event["message_details"] =
                message_unread_details::collect(transaction, user, realm, &messages, lowercase)
                    .await?
                    .into();
        }
        Ok(Outcome::Updated(
            Delivery {
                event,
                push_message_ids: Vec::new(),
            },
            ignored_channels,
            count,
        ))
    }

    async fn unsubscribed(
        &self,
        transaction: &Transaction<'_>,
        user: i32,
    ) -> Result<(BTreeSet<i32>, Vec<i32>), Error> {
        let rows = transaction
            .query(
                "SELECT m.id, rec.type_id FROM zulip.zerver_message AS m
                 JOIN zulip.zerver_recipient AS rec ON rec.id = m.recipient_id
                 WHERE m.id = ANY($2) AND rec.type = 2 AND NOT EXISTS (
                     SELECT 1 FROM zulip.zerver_subscription AS sub
                     WHERE sub.user_profile_id = $1 AND sub.recipient_id = rec.id AND sub.active
                 )
                 ORDER BY m.id",
                &[&user, &self.requested],
            )
            .await?;
        let mut ignored = BTreeSet::new();
        let mut channels = Vec::new();
        for row in rows {
            ignored.insert(row.try_get(0)?);
            channels.push(row.try_get(1)?);
        }
        Ok((ignored, set_order(&channels).collect()))
    }
}
