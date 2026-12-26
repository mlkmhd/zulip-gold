use std::{sync::LazyLock, time::SystemTime};

use axum::{
    extract::Request,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use tokio_postgres::{Client, Error, Row, Transaction};

use super::{database::postgres_sql, form::Form};
use crate::{
    scheduled_fields::{MessageFields, Recipient, ScheduledJob},
    scheduled_input::{self, ArgumentKind, ScheduledArgument},
    scheduled_validation::delivery_time_is_in_range,
    scheduled_writes::RESCHEDULE_SQL,
};

pub(super) const PATH: &str = "/api/v1/scheduled_messages";
pub(super) const SESSION_PATH: &str = "/json/scheduled_messages";
pub(super) const DETAIL_PATH: &str = "/api/v1/scheduled_messages/{id}";
pub(super) const SESSION_DETAIL_PATH: &str = "/json/scheduled_messages/{id}";
pub(super) const REMINDERS_PATH: &str = "/api/v1/reminders";
pub(super) const SESSION_REMINDERS_PATH: &str = "/json/reminders";
pub(super) const REMINDER_DETAIL_PATH: &str = "/api/v1/reminders/{id}";
pub(super) const SESSION_REMINDER_DETAIL_PATH: &str = "/json/reminders/{id}";
const STREAM: i16 = 2;
pub(super) const DELIVERY_TIMESTAMP: &str = "scheduled_delivery_timestamp";
const MESSAGE_FIELDS: &[&str] = &["content", "to", "topic", "subject", "type"];
const SELECT_JOB_FIELDS: &str = "
    SELECT m.id, m.subject, m.content, m.rendered_content, m.failed,
           m.reminder_target_message_id, r.type AS recipient_type, r.type_id AS recipient_type_id,
           trunc(extract(epoch FROM m.scheduled_timestamp)::double precision)::bigint AS delivery_timestamp,
           CASE WHEN r.type <> $1 THEN ARRAY(
               SELECT s.user_profile_id FROM zulip.zerver_subscription AS s
               WHERE s.recipient_id = r.id ORDER BY s.user_profile_id
           ) ELSE ARRAY[]::integer[] END AS recipient_users
    FROM zulip.zerver_scheduledmessage AS m
    JOIN zulip.zerver_recipient AS r ON r.id = m.recipient_id";

pub(super) async fn write_form(request: Request) -> Option<Form> {
    // Browsers include an explicit UTF-8 charset on form submissions.
    let mut content_types = request.headers().get_all(header::CONTENT_TYPE).iter();
    let value = content_types.next()?.to_str().ok()?;
    let mut parts = value.split(';');
    let media = parts.next()?.trim();
    if !media.eq_ignore_ascii_case("application/x-www-form-urlencoded")
        || parts.next().is_some_and(|parameter| {
            !parameter
                .trim()
                .split_once('=')
                .is_some_and(|(key, value)| {
                    key.trim().eq_ignore_ascii_case("charset")
                        && (value.trim().eq_ignore_ascii_case("utf-8")
                            || value.trim().eq_ignore_ascii_case("\"utf-8\""))
                })
        })
        || parts.next().is_some()
        || content_types.next().is_some()
        || request.headers().contains_key(header::CONTENT_ENCODING)
    {
        return None;
    }
    Form::parse(request).await.ok()
}

pub(super) fn reschedule_timestamp(form: &Form) -> Option<i64> {
    // Unknown parameters do not turn a time change into a content edit.
    if MESSAGE_FIELDS.iter().any(|name| form.value(name).is_some()) {
        return None;
    }
    timestamp(form)
}

pub(super) fn processed_parameters(form: &Form, creating: bool) -> Vec<&'static str> {
    let mut fields = MESSAGE_FIELDS.to_vec();
    fields.push(DELIVERY_TIMESTAMP);
    if creating {
        fields.push("read_by_sender");
    }
    // Middleware reads the client before Django unpacks a PATCH body.
    if creating || form.has_query_client() {
        fields.push("client");
    }
    fields
}

pub(super) fn timestamp(form: &Form) -> Option<i64> {
    let ScheduledArgument::Integer(timestamp) =
        scheduled_input::parse(form.value(DELIVERY_TIMESTAMP)?, ArgumentKind::Integer)?
    else {
        return None;
    };
    // Keep Python datetime conversion errors on the Django path.
    delivery_time_is_in_range(timestamp).then_some(timestamp)
}

pub(super) fn django_fallback(browser: bool) -> Response {
    // nginx handles a named X-Accel-Redirect without changing the method or body.
    let location = if browser {
        "@zulip_django_scheduled_messages_web"
    } else {
        "@zulip_django_scheduled_messages_api"
    };
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", location)],
    )
        .into_response()
}

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(i16)]
pub(super) enum JobKind {
    Message = 1,
    Reminder = 2,
}

impl ScheduledJob {
    fn from_row(row: &Row, user_id: i32, kind: JobKind) -> Result<Self, Error> {
        let recipient = if row.try_get::<_, i16>("recipient_type")? == STREAM {
            Recipient::Channel {
                to: row.try_get("recipient_type_id")?,
                topic: row.try_get("subject")?,
            }
        } else {
            let mut users: Vec<i32> = row.try_get("recipient_users")?;
            if users.len() > 1 {
                users.retain(|&id| id != user_id);
            }
            Recipient::Direct { to: users }
        };
        let id = row.try_get("id")?;
        let fields = MessageFields {
            recipient,
            content: row.try_get("content")?,
            rendered_content: row.try_get("rendered_content")?,
            scheduled_delivery_timestamp: row.try_get("delivery_timestamp")?,
            failed: row.try_get("failed")?,
        };
        Ok(match kind {
            JobKind::Message => Self::Message {
                scheduled_message_id: id,
                fields,
            },
            JobKind::Reminder => Self::Reminder {
                reminder_id: id,
                fields,
                reminder_target_message_id: row.try_get("reminder_target_message_id")?,
            },
        })
    }
}

impl JobKind {
    pub(super) fn collection(self) -> &'static str {
        match self {
            Self::Message => "scheduled_messages",
            Self::Reminder => "reminders",
        }
    }

    pub(super) fn event_field(self) -> &'static str {
        match self {
            Self::Message => "scheduled_message",
            Self::Reminder => "reminder",
        }
    }

    pub(super) fn id_field(self) -> &'static str {
        match self {
            Self::Message => "scheduled_message_id",
            Self::Reminder => "reminder_id",
        }
    }

    pub(super) fn delete_activity(self) -> &'static str {
        match self {
            Self::Message => "delete_scheduled_messages",
            Self::Reminder => "delete_reminder",
        }
    }

    pub(super) fn removed_event(self, id: i64) -> serde_json::Value {
        serde_json::json!({"type": self.collection(), "op": "remove", (self.id_field()): id})
    }
}

pub(super) async fn list(
    database: &Client,
    user_id: i32,
    realm_id: i32,
    kind: JobKind,
) -> Result<Vec<ScheduledJob>, Error> {
    static SQL: LazyLock<String> = LazyLock::new(|| {
        format!(
            "{SELECT_JOB_FIELDS}
             WHERE m.sender_id = $2 AND m.realm_id = $3
               AND m.delivery_type = $4 AND NOT m.delivered
             ORDER BY m.scheduled_timestamp"
        )
    });
    database
        .query(
            SQL.as_str(),
            &[&STREAM, &user_id, &realm_id, &(kind as i16)],
        )
        .await?
        .iter()
        .map(|row| ScheduledJob::from_row(row, user_id, kind))
        .collect()
}

pub(super) async fn pending_job(
    database: &Client,
    user_id: i32,
    realm_id: i32,
    id: i64,
    kind: JobKind,
) -> Result<Option<ScheduledJob>, Error> {
    static SQL: LazyLock<String> = LazyLock::new(|| {
        format!(
            "{SELECT_JOB_FIELDS}
             WHERE m.id = $2 AND m.sender_id = $3 AND m.realm_id = $4
               AND m.delivery_type = $5 AND NOT m.delivered"
        )
    });
    database
        .query_opt(
            SQL.as_str(),
            &[&STREAM, &id, &user_id, &realm_id, &(kind as i16)],
        )
        .await?
        .map(|row| ScheduledJob::from_row(&row, user_id, kind))
        .transpose()
}

pub(super) enum RescheduleOutcome {
    Updated(ScheduledJob),
    Missing,
    Delivered,
    NotUpdated,
}

pub(super) async fn read_job(
    transaction: &Transaction<'_>,
    user_id: i32,
    id: i64,
    kind: JobKind,
) -> Result<ScheduledJob, Error> {
    static SELECT_SQL: LazyLock<String> =
        LazyLock::new(|| format!("{SELECT_JOB_FIELDS} WHERE m.id = $2 AND m.sender_id = $3"));
    let row = transaction
        .query_one(SELECT_SQL.as_str(), &[&STREAM, &id, &user_id])
        .await?;
    ScheduledJob::from_row(&row, user_id, kind)
}

pub(super) async fn reschedule(
    database: &mut Client,
    user_id: i32,
    id: i64,
    timestamp: SystemTime,
    client_id: i32,
) -> Result<RescheduleOutcome, Error> {
    static UPDATE_SQL: LazyLock<String> = LazyLock::new(|| postgres_sql(RESCHEDULE_SQL));
    let transaction = database.transaction().await?;
    let status = transaction
        .query_one(
            UPDATE_SQL.as_str(),
            &[
                &id,
                &user_id,
                &(JobKind::Message as i16),
                &timestamp,
                &client_id,
            ],
        )
        .await?;
    let status: &str = status.try_get(0)?;
    let outcome = match status {
        "updated" => {
            RescheduleOutcome::Updated(read_job(&transaction, user_id, id, JobKind::Message).await?)
        }
        "missing" => RescheduleOutcome::Missing,
        "delivered" => RescheduleOutcome::Delivered,
        _ => RescheduleOutcome::NotUpdated,
    };
    if matches!(outcome, RescheduleOutcome::Updated(_)) {
        transaction.commit().await?;
    } else {
        transaction.rollback().await?;
    }
    Ok(outcome)
}

pub(super) async fn delete(
    database: &mut Client,
    user_id: i32,
    id: i64,
    kind: JobKind,
) -> Result<bool, Error> {
    let transaction = database.transaction().await?;
    let found = transaction
        .query_one(
            "WITH deleted AS (
                 DELETE FROM zulip.zerver_scheduledmessage
                 WHERE id = $1 AND sender_id = $2 AND delivery_type = $3
                 RETURNING id
             ), unlinked AS (
                 DELETE FROM zulip.zerver_attachment_scheduled_messages AS link
                 USING deleted WHERE link.scheduledmessage_id = deleted.id
             )
             SELECT EXISTS (SELECT 1 FROM deleted)",
            &[&id, &user_id, &(kind as i16)],
        )
        .await?
        .try_get(0)?;
    transaction.commit().await?;
    Ok(found)
}
