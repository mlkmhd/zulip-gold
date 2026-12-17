use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio_postgres::{Error, Transaction};

use crate::{draft_recipients::CHANNEL_RECIPIENT_SQL, subscription_settings::Property};

use super::{database::postgres_sql, form::Form};

pub(super) const PATH: &str = "/api/v1/users/me/subscriptions/properties";
pub(super) const SESSION_PATH: &str = "/json/users/me/subscriptions/properties";
pub(super) const DETAIL_PATH: &str = "/api/v1/users/me/subscriptions/{id}";
pub(super) const SESSION_DETAIL_PATH: &str = "/json/users/me/subscriptions/{id}";

#[derive(Deserialize)]
#[serde(untagged)]
enum Setting {
    Boolean(bool),
    Color(String),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawChange {
    stream_id: i64,
    property: String,
    value: Setting,
}

pub(super) struct Change {
    pub stream: i64,
    property: Property,
    value: Setting,
}

pub(super) enum Outcome {
    MissingActor,
    MissingChannel,
    NotSubscribed,
    Changed(Vec<Value>),
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let location = if browser {
        "@zulip_django_subscription_write_web"
    } else {
        "@zulip_django_subscription_write_api"
    };
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", location)],
    )
        .into_response()
}

impl RawChange {
    fn checked(self) -> Option<Change> {
        let property = Property::from_name(&self.property)?;
        let value = match self.value {
            Setting::Color(color) if matches!(property, Property::Color) => {
                let hex = color.strip_prefix('#')?;
                let hex = hex.strip_suffix('\n').unwrap_or(hex);
                if !(3..=6).contains(&hex.len())
                    || !hex.bytes().all(|byte| byte.is_ascii_hexdigit())
                {
                    return None;
                }
                Setting::Color(color)
            }
            Setting::Boolean(value) if !matches!(property, Property::Color) => {
                Setting::Boolean(property.muted_value(value).unwrap_or(value))
            }
            _ => return None,
        };
        Some(Change {
            stream: self.stream_id,
            property,
            value,
        })
    }
}

impl Change {
    pub fn from_form(form: &Form, stream: Option<i64>) -> Option<Vec<Self>> {
        if let Some(stream) = stream {
            let raw = form.value("value")?;
            let value = match serde_json::from_str::<bool>(raw) {
                Ok(value) => Setting::Boolean(value),
                Err(_) => Setting::Color(raw.to_owned()),
            };
            return Some(vec![
                RawChange {
                    stream_id: stream,
                    property: form.value("property")?.to_owned(),
                    value,
                }
                .checked()?,
            ]);
        }
        if form.post_value("method").is_some() {
            return None;
        }
        let values =
            serde_json::from_str::<Vec<RawChange>>(form.value("subscription_data")?).ok()?;
        values.into_iter().map(RawChange::checked).collect()
    }

    pub async fn apply(
        &self,
        transaction: &Transaction<'_>,
        user: i32,
        realm: i32,
    ) -> Result<Outcome, Error> {
        let Some(actor) = transaction
            .query_opt(
                "SELECT role = 600 FROM zulip.zerver_userprofile
             WHERE id = $1 AND realm_id = $2 AND is_active",
                &[&user, &realm],
            )
            .await?
        else {
            return Ok(Outcome::MissingActor);
        };
        let guest: bool = actor.try_get(0)?;
        let Some(channel) = transaction
            .query_opt(
                &postgres_sql(CHANNEL_RECIPIENT_SQL),
                &[&user, &self.stream, &realm, &guest],
            )
            .await?
        else {
            return Ok(Outcome::MissingChannel);
        };
        let recipient: i32 = channel.try_get(0)?;
        let property = self.property.database_name();
        let lookup = format!(
            "SELECT id::bigint, to_jsonb({property})::text FROM zulip.zerver_subscription
             WHERE user_profile_id = $1 AND recipient_id = $2 AND active FOR NO KEY UPDATE",
        );
        let Some(row) = transaction.query_opt(&lookup, &[&user, &recipient]).await? else {
            return Ok(Outcome::NotSubscribed);
        };
        let id: i64 = row.try_get(0)?;
        let previous = row
            .try_get::<_, Option<&str>>(1)?
            .map_or(Value::Null, |value| {
                serde_json::from_str(value).expect("database formatted JSON value")
            });
        let statement =
            format!("UPDATE zulip.zerver_subscription SET {property} = $1 WHERE id = $2::bigint");
        let current = match &self.value {
            Setting::Boolean(value) => {
                transaction.execute(&statement, &[value, &id]).await?;
                json!(value)
            }
            Setting::Color(value) => {
                transaction.execute(&statement, &[value, &id]).await?;
                json!(value)
            }
        };
        let details = json!({"property": property, "1": previous, "2": current});
        transaction
            .execute(
                "INSERT INTO zulip.zerver_realmauditlog (
                realm_id, event_type, event_time, acting_user_id, modified_user_id,
                modified_stream_id, extra_data, backfilled
             ) VALUES ($1, 304, clock_timestamp(), $2, $2, $3, CAST($4 AS text)::jsonb, false)",
                &[&realm, &user, &self.stream, &details.to_string()],
            )
            .await?;
        let event = |name, value| {
            json!({"type": "subscription", "op": "update", "property": name,
                   "value": value, "stream_id": self.stream})
        };
        let mut events = Vec::new();
        if let Setting::Boolean(muted) = self.value
            && matches!(self.property, Property::HomeView | Property::Muted)
        {
            events.push(event("in_home_view", json!(!muted)));
        }
        events.push(event(property, current));
        Ok(Outcome::Changed(events))
    }
}
