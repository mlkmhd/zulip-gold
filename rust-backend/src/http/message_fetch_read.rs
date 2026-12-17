use std::sync::LazyLock;

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use tokio_postgres::{Error, Transaction};

use super::{
    form::Form,
    message_access::VISIBLE_MESSAGES,
    own_profile::ProfileReadRehearsal,
    read_message::{self, Outcome, Selection as MessageSelection},
};

pub(super) const PATH: &str = "/api/v1/messages";
pub(super) const SESSION_PATH: &str = "/json/messages";
pub(super) const FIELDS: &[&str] = &[
    "client",
    "allow_empty_topic_name",
    "anchor",
    "anchor_date",
    "apply_markdown",
    "client_gravatar",
    "message_ids",
    "include_anchor",
    "narrow",
    "num_after",
    "num_before",
    "use_first_unread_anchor",
];

const NEWEST: i64 = 10_000_000_000_000_000;
const PAGE_LIMIT: i64 = 5000;

const RECEIPT_SCOPE: &str = "
    WITH RECURSIVE actor AS (
        SELECT id, role FROM zulip.zerver_userprofile
        WHERE id = $1 AND realm_id = $2 AND is_active
    ), member_groups(id) AS (
        SELECT membership.user_group_id FROM zulip.zerver_usergroupmembership AS membership
        JOIN actor ON actor.id = membership.user_profile_id AND actor.role <> 600
        UNION
        SELECT relation.supergroup_id FROM zulip.zerver_groupgroupmembership AS relation
        JOIN member_groups AS group_id ON group_id.id = relation.subgroup_id
    ), receipts AS NOT MATERIALIZED (
        SELECT own.message_id AS id, own.flags, recipient.type AS recipient_type,
               recipient.id AS recipient_id, m.subject
        FROM actor JOIN zulip.zerver_usermessage AS own ON own.user_profile_id = actor.id
        JOIN zulip.zerver_message AS m ON m.id = own.message_id
        JOIN zulip.zerver_recipient AS recipient ON recipient.id = m.recipient_id
        LEFT JOIN zulip.zerver_stream AS s ON recipient.type = 2 AND s.recipient_id = recipient.id
        WHERE recipient.type <> 2 OR (
            s.realm_id = $2 AND (
                (NOT s.invite_only AND actor.role <> 600)
                OR EXISTS (
                    SELECT 1 FROM zulip.zerver_subscription AS sub
                    WHERE sub.recipient_id = s.recipient_id AND sub.user_profile_id = actor.id AND sub.active
                )
                OR EXISTS (
                    SELECT 1 FROM member_groups AS g
                    WHERE g.id IN (s.can_subscribe_group_id, s.can_add_subscribers_group_id)
                )
            )
        )
    )
";

enum Request {
    Ids(Vec<i32>),
    Window(RangeRequest),
}

#[derive(Clone, Copy)]
enum Anchor {
    Id(i64),
    FirstUnread,
}

pub(super) struct Selection {
    request: Request,
    rendered: bool,
    empty_topic: bool,
    client_gravatar: bool,
}

struct Window {
    ids: Vec<i32>,
    found_anchor: bool,
    found_oldest: bool,
    found_newest: bool,
    history_limited: bool,
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let location = if browser {
        "@zulip_django_message_fetch_web"
    } else {
        "@zulip_django_message_fetch_api"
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
        if let Some(raw) = form.value("narrow") {
            match serde_json::from_str::<Value>(raw).ok()? {
                Value::Null => {}
                Value::Array(conditions) if conditions.is_empty() => {}
                _ => return None,
            }
        }
        let count = |key| match form.value(key) {
            Some(raw) => serde_json::from_str::<i64>(raw).ok(),
            None => Some(0),
        };
        let before = count("num_before")?;
        let after = count("num_after")?;
        let include_anchor = form.json_bool("include_anchor").ok()?.unwrap_or(true);
        let first_unread = form
            .json_bool("use_first_unread_anchor")
            .ok()?
            .unwrap_or(false);
        if before < 0
            || after < 0
            || before.saturating_add(after) > PAGE_LIMIT
            || (!include_anchor && before > 0 && after > 0)
        {
            return None;
        }
        let ids = if let Some(raw) = form.value("message_ids") {
            serde_json::from_str::<Option<Vec<i32>>>(raw).ok()?
        } else {
            None
        };
        let anchor = form.value("anchor");
        let request = if let Some(ids) = ids {
            if anchor.is_some()
                || first_unread
                || before != 0
                || after != 0
                || ids.len() > PAGE_LIMIT as usize
                || ids.iter().any(|id| *id < 0)
            {
                return None;
            }
            Request::Ids(ids)
        } else {
            let anchor = if first_unread {
                Anchor::FirstUnread
            } else {
                match anchor? {
                    "oldest" => Anchor::Id(0),
                    "newest" => Anchor::Id(NEWEST),
                    "first_unread" => Anchor::FirstUnread,
                    value => Anchor::Id(value.trim().parse::<i64>().ok()?.clamp(0, NEWEST)),
                }
            };
            Request::Window(RangeRequest {
                anchor,
                before,
                after,
                include_anchor,
            })
        };
        Some(Self {
            request,
            rendered: form.json_bool("apply_markdown").ok()?.unwrap_or(true),
            empty_topic: form
                .json_bool("allow_empty_topic_name")
                .ok()?
                .unwrap_or(false),
            client_gravatar: form.json_bool("client_gravatar").ok()?.unwrap_or(true),
        })
    }

    pub async fn read(
        &self,
        transaction: &Transaction<'_>,
        viewer: i32,
        realm: i32,
        client: &str,
        avatars: &ProfileReadRehearsal,
    ) -> Result<Option<Value>, Error> {
        let cutoff: i32 = transaction
            .query_one(
                "SELECT first_visible_message_id FROM zulip.zerver_realm WHERE id = $1",
                &[&realm],
            )
            .await?
            .try_get(0)?;
        let (window, anchor) = match &self.request {
            Request::Ids(ids) => (
                Window {
                    ids: ids.iter().copied().filter(|id| *id >= cutoff).collect(),
                    found_anchor: false,
                    found_oldest: false,
                    found_newest: false,
                    history_limited: false,
                },
                None,
            ),
            Request::Window(range) => {
                let anchor = match range.anchor {
                    Anchor::Id(id) => id,
                    Anchor::FirstUnread => first_unread(transaction, viewer, realm).await?,
                };
                (
                    select_window(transaction, viewer, realm, cutoff, range, anchor).await?,
                    Some(anchor),
                )
            }
        };
        static PAYLOAD: LazyLock<String> = LazyLock::new(|| {
            format!(
                "{VISIBLE_MESSAGES}{} WHERE usr.user_profile_id IS NOT NULL ORDER BY m.id",
                read_message::PAYLOAD,
            )
        });
        let mut messages = Vec::new();
        for row in transaction
            .query(PAYLOAD.as_str(), &[&viewer, &realm, &window.ids])
            .await?
        {
            let id: i32 = row.try_get("id")?;
            let selection =
                MessageSelection::for_row(i64::from(id), self.rendered, self.empty_topic);
            match selection.format_row(&row, realm, client, avatars, self.client_gravatar)? {
                Outcome::Present(payload) => messages.push(payload.message),
                Outcome::Delegate | Outcome::Missing => return Ok(None),
            }
        }
        let mut response = json!({
            "messages": messages, "history_limited": window.history_limited,
            "found_anchor": window.found_anchor, "found_oldest": window.found_oldest,
            "found_newest": window.found_newest,
        });
        if let Some(anchor) = anchor {
            response["anchor"] = json!(anchor);
        }
        Ok(Some(response))
    }
}

struct RangeRequest {
    anchor: Anchor,
    before: i64,
    after: i64,
    include_anchor: bool,
}

async fn select_window(
    transaction: &Transaction<'_>,
    viewer: i32,
    realm: i32,
    cutoff: i32,
    range: &RangeRequest,
    anchor: i64,
) -> Result<Window, Error> {
    static BEFORE: LazyLock<String> = LazyLock::new(|| {
        format!(
            "{RECEIPT_SCOPE} SELECT id FROM receipts WHERE id <= $3::bigint ORDER BY id DESC LIMIT $4"
        )
    });
    static AFTER: LazyLock<String> = LazyLock::new(|| {
        format!(
            "{RECEIPT_SCOPE} SELECT id FROM receipts WHERE id >= $3::bigint ORDER BY id LIMIT $4"
        )
    });
    static SINGLE: LazyLock<String> =
        LazyLock::new(|| format!("{RECEIPT_SCOPE} SELECT id FROM receipts WHERE id = $3::bigint"));
    let RangeRequest {
        before,
        after,
        include_anchor,
        ..
    } = *range;
    let leftmost = anchor == 0;
    let rightmost = anchor >= NEWEST;
    let after = if rightmost { 0 } else { after };
    let wants_before = !leftmost && before > 0;
    let wants_after = !rightmost && after > 0;
    let mut ids = Vec::new();
    if wants_before {
        let boundary = anchor - i64::from(wants_after || !include_anchor);
        let limit = before + i64::from(!rightmost && !wants_after && include_anchor);
        ids.extend(
            transaction
                .query(BEFORE.as_str(), &[&viewer, &realm, &boundary, &limit])
                .await?,
        );
    }
    if wants_after {
        let boundary = if leftmost {
            0
        } else {
            (anchor + i64::from(!include_anchor)).max(i64::from(cutoff))
        };
        let limit = after + i64::from(include_anchor);
        ids.extend(
            transaction
                .query(AFTER.as_str(), &[&viewer, &realm, &boundary, &limit])
                .await?,
        );
    }
    if !wants_before && !wants_after {
        ids.extend(
            transaction
                .query(SINGLE.as_str(), &[&viewer, &realm, &anchor])
                .await?,
        );
    }
    let mut ids = ids
        .iter()
        .map(|row| row.try_get::<_, i32>(0))
        .collect::<Result<Vec<_>, _>>()?;
    let selected_count = ids.len();
    ids.retain(|id| *id >= cutoff);
    ids.sort_unstable();
    let limited = ids.len() != selected_count;
    let anchor_start = ids.partition_point(|id| i64::from(*id) < anchor);
    let after_start = ids.partition_point(|id| i64::from(*id) <= anchor);
    let start = if before == 0 {
        0
    } else {
        anchor_start.saturating_sub(before as usize)
    };
    let end = if after == 0 {
        ids.len()
    } else {
        (after_start + after as usize).min(ids.len())
    };
    let found_oldest = leftmost || (anchor_start - start) < before as usize;
    let found_newest = rightmost || (end - after_start) < after as usize;
    Ok(Window {
        ids: ids[start..end].to_vec(),
        found_anchor: after_start - anchor_start == 1,
        found_oldest,
        found_newest,
        history_limited: limited && found_oldest,
    })
}

async fn first_unread(
    transaction: &Transaction<'_>,
    viewer: i32,
    realm: i32,
) -> Result<i64, Error> {
    static SQL: LazyLock<String> = LazyLock::new(|| {
        format!(
            "{RECEIPT_SCOPE}
         SELECT id FROM receipts
         WHERE (flags & 1) = 0 AND NOT EXISTS (
             SELECT 1 FROM zulip.zerver_usertopic AS topic
             WHERE topic.user_profile_id = $1 AND topic.recipient_id = receipts.recipient_id
               AND upper(topic.topic_name::text) = upper(receipts.subject::text)
               AND topic.visibility_policy = 1
         ) AND (
             recipient_type <> 2
             OR NOT EXISTS (
                 SELECT 1 FROM zulip.zerver_subscription AS muted
                 WHERE muted.user_profile_id = $1 AND muted.recipient_id = receipts.recipient_id
                   AND muted.active AND muted.is_muted
             )
             OR EXISTS (
                 SELECT 1 FROM zulip.zerver_usertopic AS topic
                 WHERE topic.user_profile_id = $1 AND topic.recipient_id = receipts.recipient_id
                   AND upper(topic.topic_name::text) = upper(receipts.subject::text)
                   AND topic.visibility_policy IN (2, 3)
             )
         ) ORDER BY id LIMIT 1"
        )
    });
    let row = transaction
        .query_opt(SQL.as_str(), &[&viewer, &realm])
        .await?;
    match row {
        Some(row) => Ok(i64::from(row.try_get::<_, i32>(0)?)),
        None => Ok(NEWEST),
    }
}
