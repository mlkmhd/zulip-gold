use std::{sync::LazyLock, time::SystemTime};

use axum::{
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use jiter::JsonValue;
use serde::Serialize;
use tokio_postgres::{Client, Error, Transaction};

use crate::direct_message_group::{PIN_EXISTING_SQL, member_hash};

use super::{
    database::postgres_sql,
    form::{Form, FormError},
    locale::Locales,
};

pub(super) const PATH: &str = "/api/v1/users/me/dm_conversations/pin";
pub(super) const SESSION_PATH: &str = "/json/users/me/dm_conversations/pin";

#[derive(Serialize)]
pub(super) struct Conversation {
    user_ids: Vec<i32>,
    max_message_id: i32,
    pinned: bool,
}

pub(super) async fn recent(database: &Client, user: i32) -> Result<Vec<Conversation>, Error> {
    let rows = database
        .query(
            "WITH recent_ids AS MATERIALIZED (
                SELECT message_id FROM zulip.zerver_usermessage
                WHERE user_profile_id = $1 AND (flags & 2048) <> 0
                ORDER BY message_id DESC LIMIT 1000
             ), recent AS (
                SELECT m.recipient_id, max(m.id) AS max_message_id
                FROM recent_ids JOIN zulip.zerver_message AS m ON m.id = recent_ids.message_id
                GROUP BY m.recipient_id
             ), pinned AS (
                SELECT sub.recipient_id FROM zulip.zerver_subscription AS sub
                JOIN zulip.zerver_recipient AS recipient ON recipient.id = sub.recipient_id
                WHERE sub.user_profile_id = $1 AND sub.pin_to_top AND recipient.type = 3
             ), conversations AS (
                SELECT * FROM recent
                UNION ALL
                SELECT pinned.recipient_id, latest.id FROM pinned
                JOIN LATERAL (
                    SELECT m.id FROM zulip.zerver_message AS m
                    JOIN zulip.zerver_usermessage AS own ON own.message_id = m.id
                    WHERE m.recipient_id = pinned.recipient_id AND own.user_profile_id = $1
                    ORDER BY m.id DESC LIMIT 1
                ) AS latest ON NOT EXISTS (SELECT 1 FROM recent WHERE recipient_id = pinned.recipient_id)
             )
             SELECT ARRAY(
                SELECT member.user_profile_id FROM zulip.zerver_subscription AS member
                WHERE member.recipient_id = conversations.recipient_id AND member.user_profile_id <> $1
                ORDER BY member.user_profile_id
             ), conversations.max_message_id, pinned.recipient_id IS NOT NULL
             FROM conversations LEFT JOIN pinned USING (recipient_id)
             ORDER BY conversations.max_message_id DESC",
            &[&user],
        )
        .await?;
    rows.iter()
        .map(|row| {
            Ok(Conversation {
                user_ids: row.try_get(0)?,
                max_message_id: row.try_get(1)?,
                pinned: row.try_get(2)?,
            })
        })
        .collect()
}

pub(super) struct Pin {
    member_ids: Option<Vec<i32>>,
    pinned: bool,
}

pub(super) enum Outcome {
    Changed(serde_json::Value),
    Unchanged,
    MissingConversation,
    InconsistentSubscription,
}

fn parse_members(raw: &str) -> Result<Option<Vec<i32>>, FormError> {
    let value =
        JsonValue::parse(raw.as_bytes(), true).map_err(|_| FormError::InvalidJson("user_ids"))?;
    let JsonValue::Array(items) = value else {
        return Err(FormError::ExpectedList("user_ids"));
    };
    let mut members = Vec::with_capacity(items.len());
    let mut all_ids_fit = true;
    for (index, item) in items.iter().enumerate() {
        match item {
            JsonValue::Int(value) => match i32::try_from(*value) {
                Ok(id) => members.push(id),
                Err(_) => all_ids_fit = false,
            },
            JsonValue::BigInt(_) => all_ids_fit = false,
            _ => return Err(FormError::ExpectedIntegerItem("user_ids", index)),
        }
    }
    // An out-of-range participant cannot have a subscription. Dropping it
    // could identify a different, existing conversation.
    Ok(all_ids_fit.then_some(members))
}

impl Pin {
    pub(super) fn from_form(form: &Form) -> Result<Self, FormError> {
        let members = form
            .value("user_ids")
            .ok_or(FormError::Missing("user_ids"))?;
        Ok(Self {
            member_ids: parse_members(members)?,
            pinned: form
                .json_bool("pinned")?
                .ok_or(FormError::Missing("pinned"))?,
        })
    }

    pub(super) async fn apply(
        self,
        transaction: &Transaction<'_>,
        actor: i32,
    ) -> Result<Outcome, Error> {
        static SQL: LazyLock<String> = LazyLock::new(|| postgres_sql(PIN_EXISTING_SQL));

        let Some(mut members) = self.member_ids else {
            return Ok(Outcome::MissingConversation);
        };
        members.push(actor);
        members.sort_unstable();
        members.dedup();
        let count = i32::try_from(members.len()).expect("form size bounds the member count");
        let row = transaction
            .query_one(
                SQL.as_str(),
                &[
                    &member_hash(&members),
                    &count,
                    &actor,
                    &self.pinned,
                    &actor,
                    &self.pinned,
                    &self.pinned,
                ],
            )
            .await?;
        Ok(match row.try_get::<_, &str>(0)? {
            "changed" => {
                members.retain(|&member| member != actor);
                Outcome::Changed(serde_json::json!({
                    "type": "direct_message_conversation",
                    "user_ids": members,
                    "pinned": self.pinned,
                }))
            }
            "unchanged" => Outcome::Unchanged,
            "missing_conversation" => Outcome::MissingConversation,
            _ => Outcome::InconsistentSubscription,
        })
    }
}

pub(super) async fn options(headers: HeaderMap) -> Response {
    method_response(StatusCode::NO_CONTENT, &headers, "")
}

pub(super) async fn unsupported_method(headers: HeaderMap) -> Response {
    method_not_allowed(&headers)
}

pub(super) fn method_not_allowed(headers: &HeaderMap) -> Response {
    method_response(
        StatusCode::METHOD_NOT_ALLOWED,
        headers,
        r#"{"result":"error","msg":"Method Not Allowed","allowed_methods":["POST"]}"#,
    )
}

fn method_response(status: StatusCode, headers: &HeaderMap, body: &'static str) -> Response {
    let expires = httpdate::fmt_http_date(SystemTime::now());
    (
        status,
        [
            (header::ALLOW, "POST"),
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CONTENT_LANGUAGE, Locales::for_request(headers)),
            (header::VARY, "Accept-Language"),
            (header::CACHE_CONTROL, super::user_reads::NEVER_CACHE),
            (header::EXPIRES, expires.as_str()),
        ],
        body,
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_strict_integer_validation_and_does_not_drop_out_of_range_ids() {
        assert!(matches!(parse_members("[]"), Ok(Some(ids)) if ids.is_empty()));
        assert!(matches!(parse_members("[2147483648,4]"), Ok(None)));
        assert!(matches!(parse_members("[9223372036854775808,4]"), Ok(None)));
        assert!(matches!(
            parse_members("[2147483648,true]"),
            Err(FormError::ExpectedIntegerItem("user_ids", 1))
        ));
        assert!(matches!(
            parse_members("[1.0]"),
            Err(FormError::ExpectedIntegerItem("user_ids", 0))
        ));
        assert!(matches!(
            parse_members("{}"),
            Err(FormError::ExpectedList("user_ids"))
        ));
        assert!(matches!(
            parse_members("["),
            Err(FormError::InvalidJson("user_ids"))
        ));
    }
}
