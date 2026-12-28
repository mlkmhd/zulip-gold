use std::sync::LazyLock;

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::Serialize;
use serde_json::{Value, json};
use tokio_postgres::{Error, Transaction};

use crate::{
    draft_recipients::CHANNEL_MESSAGE_HISTORY_SCOPE_SQL, draft_text::is_python_whitespace,
};

use super::{
    dm_recipient::find_group_recipient,
    form::Form,
    message_access::VISIBLE_MESSAGES,
    narrow_matches::Term,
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
        WHERE ($3::integer IS NULL OR m.recipient_id = $3)
          AND ($4::text IS NULL OR (m.is_channel_message AND upper(m.subject::text) = upper($4)))
          AND (NOT $5::boolean OR (recipient.type = 3 AND (own.flags & 2048) <> 0))
          AND (recipient.type <> 2 OR (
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
        ))
    )
";

const CHANNEL_HISTORY_SCOPE: &str = "
    WITH receipts AS NOT MATERIALIZED (
        SELECT m.id FROM zulip.zerver_message AS m
        WHERE m.realm_id = $2 AND m.recipient_id = $3
          AND ($4::text IS NULL OR upper(m.subject::text) = upper($4))
          AND NOT $5::boolean
          AND EXISTS (
              SELECT 1 FROM zulip.zerver_userprofile
              WHERE id = $1 AND realm_id = $2 AND is_active
          )
    )
";

const WEB_PUBLIC_SCOPE: &str = "
    WITH receipts AS NOT MATERIALIZED (
        SELECT m.id FROM zulip.zerver_message AS m
        JOIN zulip.zerver_stream AS s ON s.recipient_id = m.recipient_id AND s.realm_id = m.realm_id
        WHERE $1::integer IS NULL AND m.realm_id = $2 AND m.is_channel_message
          AND ($3::integer IS NULL OR m.recipient_id = $3)
          AND ($4::text IS NULL OR upper(m.subject::text) = upper($4))
          AND NOT $5::boolean
          AND s.is_web_public AND NOT s.invite_only AND s.history_public_to_subscribers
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

enum Channel {
    Name(String),
    Id(i64),
}

#[derive(Default)]
struct Narrow {
    channel: Option<Channel>,
    direct: Option<Vec<i32>>,
    topic: Option<String>,
    only_direct: bool,
}

struct Scope<'a> {
    recipient: Option<i32>,
    topic: Option<&'a str>,
    source: Source,
    empty: bool,
    only_direct: bool,
}

#[derive(Clone, Copy)]
enum Source {
    Receipts,
    ChannelHistory,
    WebPublic,
}

impl Narrow {
    fn from_query(query: Option<&str>) -> Option<Self> {
        let terms = match query {
            Some(raw) => serde_json::from_str::<Option<Vec<Term>>>(raw)
                .ok()?
                .unwrap_or_default(),
            None => Vec::new(),
        };
        Self::from_terms(terms)
    }

    fn from_terms(terms: Vec<Term>) -> Option<Self> {
        let mut filter = Self::default();
        for term in terms {
            let (operator, operand, negated) = term.into_parts();
            if negated {
                return None;
            }
            match operator.as_str() {
                "channel" | "stream" if filter.channel.is_none() => {
                    let channel = match operand {
                        Value::String(name) if !name.contains('\0') => Channel::Name(name),
                        Value::Number(id) => Channel::Id(id.as_i64()?),
                        _ => return None,
                    };
                    filter.channel = Some(channel);
                }
                "dm" | "pm-with" if filter.direct.is_none() => {
                    let ids = serde_json::from_value::<Vec<i32>>(operand).ok()?;
                    if ids.is_empty() {
                        return None;
                    }
                    filter.direct = Some(ids);
                }
                "is" if matches!(operand.as_str(), Some("dm" | "private")) => {
                    filter.only_direct = true;
                }
                "topic" if filter.topic.is_none() => {
                    let topic = operand.as_str()?;
                    if topic.contains('\0') {
                        return None;
                    }
                    filter.topic = Some(if topic == "general chat" {
                        String::new()
                    } else {
                        topic.to_owned()
                    });
                }
                _ => return None,
            }
        }
        if (filter.direct.is_some() || filter.only_direct)
            && (filter.channel.is_some() || filter.topic.is_some())
        {
            return None;
        }
        Some(filter)
    }

    async fn scope(
        &self,
        transaction: &Transaction<'_>,
        viewer: i32,
        realm: i32,
        system_bot_emails: &[&str],
    ) -> Result<Option<Scope<'_>>, Error> {
        let mut empty = false;
        let (recipient, include_history) = if let Some(channel) = &self.channel {
            let id = match channel {
                Channel::Id(id) => *id,
                Channel::Name(name) => {
                    let name = name.trim_matches(is_python_whitespace);
                    let Some(row) = transaction
                        .query_opt(
                            "SELECT id FROM zulip.zerver_stream
                         WHERE realm_id = $1 AND upper(name::text) = upper($2::text)",
                            &[&realm, &name],
                        )
                        .await?
                    else {
                        return Ok(None);
                    };
                    row.try_get(0)?
                }
            };
            let Some(row) = transaction
                .query_opt(CHANNEL_MESSAGE_HISTORY_SCOPE_SQL, &[&viewer, &realm, &id])
                .await?
            else {
                return Ok(None);
            };
            (Some(row.try_get(0)?), row.try_get(1)?)
        } else if let Some(requested) = &self.direct {
            let mut members = requested.clone();
            members.push(viewer);
            members.sort_unstable();
            members.dedup();
            let known: i64 = transaction
                .query_one(
                    "SELECT count(*) FROM zulip.zerver_userprofile AS u
                 JOIN zulip.zerver_realm AS r ON r.id = u.realm_id
                 WHERE u.id = ANY($1::integer[]) AND (u.realm_id = $2 OR (
                     r.string_id = 'zulipinternal' AND u.is_bot
                     AND lower(u.email) = ANY($3::text[])
                 ))",
                    &[&members, &realm, &system_bot_emails],
                )
                .await?
                .try_get(0)?;
            if known as usize != members.len() {
                return Ok(None);
            }
            let recipient = find_group_recipient(transaction, &members).await?;
            empty = recipient.is_none();
            (recipient, false)
        } else {
            (None, false)
        };
        Ok(Some(Scope {
            recipient,
            source: if include_history {
                Source::ChannelHistory
            } else {
                Source::Receipts
            },
            empty,
            topic: self.topic.as_deref(),
            only_direct: self.only_direct,
        }))
    }
}

pub(super) struct SummarySelection {
    narrow: Narrow,
    channel: Option<String>,
    topic: Option<String>,
}

#[derive(Serialize)]
pub(super) struct SummaryMessage {
    sender: String,
    content: String,
}

impl SummarySelection {
    pub fn from_query(query: Option<&str>) -> Option<Self> {
        let form = Form::from_query(query).ok()?;
        let terms =
            serde_json::from_str::<Option<Vec<Term>>>(form.value("narrow").unwrap_or("null"))
                .ok()?
                .unwrap_or_default();
        let has_channel = terms.iter().any(|term| term.operator() == "channel");
        let narrow = Narrow::from_terms(terms)?;
        if narrow.only_direct {
            return None;
        }
        let (channel, topic) = if let (Some(channel), Some(topic), None) =
            (&narrow.channel, &narrow.topic, &narrow.direct)
        {
            let channel = match channel {
                _ if !has_channel => None,
                Channel::Id(id) if *id != 0 => Some(id.to_string()),
                Channel::Name(name) => Some(name.clone()),
                Channel::Id(_) => None,
            };
            (channel, Some(topic.clone()))
        } else {
            (None, None)
        };
        Some(Self {
            narrow,
            channel,
            topic,
        })
    }

    pub fn prompt_context(&self) -> (Option<&str>, Option<&str>) {
        (self.channel.as_deref(), self.topic.as_deref())
    }

    pub async fn read(
        &self,
        transaction: &Transaction<'_>,
        viewer: i32,
        realm: i32,
        sender_visibility_group: Option<i64>,
        unknown_sender: &str,
    ) -> Result<Option<Vec<SummaryMessage>>, Error> {
        let Some(scope) = self.narrow.scope(transaction, viewer, realm, &[]).await? else {
            return Ok(None);
        };
        let cutoff = visibility_cutoff(transaction, realm).await?;
        let (window, _) = RangeRequest {
            anchor: Anchor::Id(NEWEST),
            before: 100,
            after: 0,
            include_anchor: true,
        }
        .select(transaction, Some(viewer), realm, cutoff, &scope)
        .await?;
        static SQL: LazyLock<String> = LazyLock::new(|| {
            format!(
                "{VISIBLE_MESSAGES}
             SELECT sender.full_name, m.content, sender.realm_id = $2 AND m.realm_id = $2, sender.id
             FROM visible JOIN zulip.zerver_message AS m ON m.id = visible.id
             JOIN zulip.zerver_userprofile AS sender ON sender.id = m.sender_id
             ORDER BY m.id"
            )
        });
        let rows = transaction
            .query(SQL.as_str(), &[&viewer, &realm, &window.ids])
            .await?;
        if rows.len() != window.ids.len() {
            return Ok(None);
        }
        let hidden = if let Some(group) = sender_visibility_group {
            let senders: Vec<i32> = rows
                .iter()
                .map(|row| row.try_get(3))
                .collect::<Result<_, _>>()?;
            super::scheduled_permissions::inaccessible_users(transaction, viewer, group, &senders)
                .await?
        } else {
            std::collections::HashSet::new()
        };
        let mut messages = Vec::with_capacity(rows.len());
        for row in rows {
            if !row.try_get::<_, bool>(2)? {
                return Ok(None);
            }
            let id: i32 = row.try_get(3)?;
            let sender = if hidden.contains(&id) {
                unknown_sender.to_owned()
            } else {
                row.try_get(0)?
            };
            messages.push(SummaryMessage {
                sender,
                content: row.try_get(1)?,
            });
        }
        Ok(Some(messages))
    }
}

pub(super) struct Selection {
    request: Request,
    narrow: Narrow,
    rendered: bool,
    empty_topic: bool,
    client_gravatar: bool,
}

pub(super) struct Window {
    pub ids: Vec<i32>,
    found_anchor: bool,
    pub found_oldest: bool,
    pub found_newest: bool,
    history_limited: bool,
}

pub(super) struct FlagSelection {
    narrow: Narrow,
    range: RangeRequest,
}

impl Anchor {
    fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "oldest" => Self::Id(0),
            "newest" => Self::Id(NEWEST),
            "first_unread" => Self::FirstUnread,
            value => Self::Id(value.trim().parse::<i64>().ok()?.clamp(0, NEWEST)),
        })
    }
}

impl FlagSelection {
    pub fn from_form(form: &Form) -> Option<Self> {
        let anchor = Anchor::parse(form.value("anchor")?)?;
        let include_anchor = form.json_bool("include_anchor").ok()?.unwrap_or(true);
        let before = serde_json::from_str::<i64>(form.value("num_before")?).ok()?;
        let after = serde_json::from_str::<i64>(form.value("num_after")?).ok()?;
        if before < 0 || after < 0 || (before > 0 && after > 0 && !include_anchor) {
            return None;
        }
        let before = before.min((PAGE_LIMIT - after).max(PAGE_LIMIT / 2));
        let after = after.min(PAGE_LIMIT - before);
        Some(Self {
            narrow: Narrow::from_query(Some(form.value("narrow")?))?,
            range: RangeRequest {
                anchor,
                before,
                after,
                include_anchor,
            },
        })
    }

    pub async fn read(
        &self,
        transaction: &Transaction<'_>,
        viewer: i32,
        realm: i32,
    ) -> Result<Option<Window>, Error> {
        let Some(scope) = self.narrow.scope(transaction, viewer, realm, &[]).await? else {
            return Ok(None);
        };
        let cutoff = visibility_cutoff(transaction, realm).await?;
        let (window, _) = self
            .range
            .select(transaction, Some(viewer), realm, cutoff, &scope)
            .await?;
        Ok(Some(window))
    }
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
        let narrow = Narrow::from_query(form.value("narrow"))?;
        Self::from_form(&form, narrow)
    }

    fn from_form(form: &Form, narrow: Narrow) -> Option<Self> {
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
                Anchor::parse(anchor?)?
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
            narrow,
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
        let system_bot_emails: Vec<_> = avatars
            .system_bot_emails
            .iter()
            .map(String::as_str)
            .collect();
        let Some(scope) = self
            .narrow
            .scope(transaction, viewer, realm, &system_bot_emails)
            .await?
        else {
            return Ok(None);
        };
        let cutoff = visibility_cutoff(transaction, realm).await?;
        let (mut window, anchor) = self
            .window(transaction, Some(viewer), realm, cutoff, &scope)
            .await?;
        if scope.empty {
            window.ids.clear();
        }
        static PAYLOAD: LazyLock<String> = LazyLock::new(|| {
            format!(
                "{VISIBLE_MESSAGES}{}
                 WHERE ($4::boolean OR usr.user_profile_id IS NOT NULL)
                   AND ($5::integer IS NULL OR m.recipient_id = $5)
                   AND ($6::text IS NULL OR (m.is_channel_message AND upper(m.subject::text) = upper($6)))
                   AND (NOT $7::boolean OR (r.type = 3 AND (usr.flags & 2048) <> 0))
                 ORDER BY m.id",
                read_message::PAYLOAD,
            )
        });
        let mut messages = Vec::new();
        for row in transaction
            .query(
                PAYLOAD.as_str(),
                &[
                    &viewer,
                    &realm,
                    &window.ids,
                    &matches!(scope.source, Source::ChannelHistory),
                    &scope.recipient,
                    &scope.topic,
                    &scope.only_direct,
                ],
            )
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
        Ok(Some(window.response(messages, anchor)))
    }

    async fn window(
        &self,
        transaction: &Transaction<'_>,
        viewer: Option<i32>,
        realm: i32,
        cutoff: i32,
        scope: &Scope<'_>,
    ) -> Result<(Window, Option<i64>), Error> {
        Ok(match &self.request {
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
                let (window, anchor) = range
                    .select(transaction, viewer, realm, cutoff, scope)
                    .await?;
                (window, Some(anchor))
            }
        })
    }
}

impl Window {
    fn response(self, messages: Vec<Value>, anchor: Option<i64>) -> Value {
        let mut response = json!({
            "messages": messages, "history_limited": self.history_limited,
            "found_anchor": self.found_anchor, "found_oldest": self.found_oldest,
            "found_newest": self.found_newest,
        });
        if let Some(anchor) = anchor {
            response["anchor"] = json!(anchor);
        }
        response
    }
}

pub(super) struct PublicSelection(Selection);

pub(super) enum PublicPage {
    AuthenticationRequired,
    UnknownChannel,
    Unsupported,
    Present(Value),
}

impl PublicSelection {
    pub fn from_query(query: Option<&str>) -> Option<Self> {
        let form = Form::from_query(query).ok()?;
        let terms: Vec<Term> = serde_json::from_str(form.value("narrow")?).ok()?;
        let mut web_public = false;
        let mut filters = Vec::new();
        for term in terms {
            let (operator, operand, negated) = term.into_parts();
            match operator.as_str() {
                "channels" | "streams" if !negated && operand.as_str() == Some("web-public") => {
                    web_public = true;
                }
                "channel" | "stream" | "topic" => filters.push(Term::Object {
                    operator,
                    operand,
                    negated,
                }),
                _ => return None,
            }
        }
        if !web_public {
            return None;
        }
        Some(Self(Selection::from_form(
            &form,
            Narrow::from_terms(filters)?,
        )?))
    }

    pub async fn read(
        &self,
        transaction: &Transaction<'_>,
        subdomain: &str,
        client: &str,
        avatars: &ProfileReadRehearsal,
    ) -> Result<PublicPage, Error> {
        let Some(realm) = transaction
            .query_opt(
                "SELECT realm.id, realm.first_visible_message_id
             FROM zulip.zerver_realm AS realm
             WHERE realm.string_id = $1 AND NOT realm.deactivated
               AND realm.enable_spectator_access AND realm.plan_type <> 2
               AND EXISTS (
                   SELECT 1 FROM zulip.zerver_stream AS s
                   WHERE s.realm_id = realm.id AND s.is_web_public
                     AND NOT s.invite_only AND s.history_public_to_subscribers
               )",
                &[&subdomain],
            )
            .await?
        else {
            return Ok(PublicPage::AuthenticationRequired);
        };
        let realm_id: i32 = realm.try_get(0)?;
        let cutoff: i32 = realm.try_get(1)?;
        let recipient = if let Some(channel) = &self.0.narrow.channel {
            let (id, name) = match channel {
                Channel::Id(id) => (Some(*id), None),
                Channel::Name(name) => (None, Some(name.trim_matches(is_python_whitespace))),
            };
            let Some(row) = transaction
                .query_opt(
                    "SELECT recipient_id FROM zulip.zerver_stream
                 WHERE realm_id = $1 AND is_web_public AND NOT invite_only
                   AND history_public_to_subscribers AND recipient_id IS NOT NULL
                   AND (id = $2::bigint OR upper(name::text) = upper($3::text))",
                    &[&realm_id, &id, &name],
                )
                .await?
            else {
                return Ok(PublicPage::UnknownChannel);
            };
            Some(row.try_get(0)?)
        } else {
            None
        };
        let scope = Scope {
            recipient,
            topic: self.0.narrow.topic.as_deref(),
            source: Source::WebPublic,
            empty: false,
            only_direct: false,
        };
        let (window, anchor) = self
            .0
            .window(transaction, None, realm_id, cutoff, &scope)
            .await?;
        static PAYLOAD: LazyLock<String> = LazyLock::new(|| {
            format!(
                "{WEB_PUBLIC_SCOPE}, visible AS (
                 SELECT id, NULL::integer AS viewer_id FROM receipts WHERE id = ANY($6::integer[])
             ) {} ORDER BY m.id",
                read_message::PAYLOAD,
            )
        });
        let mut messages = Vec::new();
        for row in transaction
            .query(
                PAYLOAD.as_str(),
                &[
                    &None::<i32>,
                    &realm_id,
                    &scope.recipient,
                    &scope.topic,
                    &scope.only_direct,
                    &window.ids,
                ],
            )
            .await?
        {
            let id: i32 = row.try_get("id")?;
            let selection =
                MessageSelection::for_row(i64::from(id), self.0.rendered, self.0.empty_topic);
            match selection.format_row(&row, realm_id, client, avatars, false)? {
                Outcome::Present(payload) => messages.push(payload.message),
                Outcome::Delegate | Outcome::Missing => return Ok(PublicPage::Unsupported),
            }
        }
        Ok(PublicPage::Present(window.response(messages, anchor)))
    }
}

struct RangeRequest {
    anchor: Anchor,
    before: i64,
    after: i64,
    include_anchor: bool,
}

impl RangeRequest {
    async fn select(
        &self,
        transaction: &Transaction<'_>,
        viewer: Option<i32>,
        realm: i32,
        cutoff: i32,
        scope: &Scope<'_>,
    ) -> Result<(Window, i64), Error> {
        let anchor = match self.anchor {
            Anchor::Id(id) => id,
            Anchor::FirstUnread => match viewer {
                Some(viewer) => first_unread(transaction, viewer, realm, scope).await?,
                None => NEWEST,
            },
        };
        let window = select_window(transaction, viewer, realm, cutoff, self, anchor, scope).await?;
        Ok((window, anchor))
    }
}

async fn visibility_cutoff(transaction: &Transaction<'_>, realm: i32) -> Result<i32, Error> {
    transaction
        .query_one(
            "SELECT first_visible_message_id FROM zulip.zerver_realm WHERE id = $1",
            &[&realm],
        )
        .await?
        .try_get(0)
}

async fn select_window(
    transaction: &Transaction<'_>,
    viewer: Option<i32>,
    realm: i32,
    cutoff: i32,
    range: &RangeRequest,
    anchor: i64,
    scope: &Scope<'_>,
) -> Result<Window, Error> {
    if scope.empty {
        return Ok(Window {
            ids: Vec::new(),
            found_anchor: false,
            found_oldest: anchor == 0 || range.before > 0,
            found_newest: anchor >= NEWEST || range.after > 0,
            history_limited: false,
        });
    }
    let source = match scope.source {
        Source::Receipts => RECEIPT_SCOPE,
        Source::ChannelHistory => CHANNEL_HISTORY_SCOPE,
        Source::WebPublic => WEB_PUBLIC_SCOPE,
    };
    let before_sql = format!(
        "{source} SELECT id FROM receipts WHERE id <= $6::bigint ORDER BY id DESC LIMIT $7"
    );
    let after_sql =
        format!("{source} SELECT id FROM receipts WHERE id >= $6::bigint ORDER BY id LIMIT $7");
    let single_sql = format!("{source} SELECT id FROM receipts WHERE id = $6::bigint");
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
                .query(
                    &before_sql,
                    &[
                        &viewer,
                        &realm,
                        &scope.recipient,
                        &scope.topic,
                        &scope.only_direct,
                        &boundary,
                        &limit,
                    ],
                )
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
                .query(
                    &after_sql,
                    &[
                        &viewer,
                        &realm,
                        &scope.recipient,
                        &scope.topic,
                        &scope.only_direct,
                        &boundary,
                        &limit,
                    ],
                )
                .await?,
        );
    }
    if !wants_before && !wants_after {
        ids.extend(
            transaction
                .query(
                    &single_sql,
                    &[
                        &viewer,
                        &realm,
                        &scope.recipient,
                        &scope.topic,
                        &scope.only_direct,
                        &anchor,
                    ],
                )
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
    scope: &Scope<'_>,
) -> Result<i64, Error> {
    if scope.empty {
        return Ok(NEWEST);
    }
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
             $3 IS NOT NULL OR recipient_type <> 2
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
        .query_opt(
            SQL.as_str(),
            &[
                &viewer,
                &realm,
                &scope.recipient,
                &scope.topic,
                &scope.only_direct,
            ],
        )
        .await?;
    match row {
        Some(row) => Ok(i64::from(row.try_get::<_, i32>(0)?)),
        None => Ok(NEWEST),
    }
}
