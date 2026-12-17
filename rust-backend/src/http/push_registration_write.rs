use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use tokio_postgres::{Error, Transaction};

use super::form::Form;

pub(super) const PATH: &str = "/api/v1/mobile_push/register";
pub(super) const SESSION_PATH: &str = "/json/mobile_push/register";
pub(super) const FIELDS: &[&str] = &[
    "client",
    "device_id",
    "push_key",
    "push_key_id",
    "token_kind",
    "token_id",
    "bouncer_public_key",
    "encrypted_push_registration",
];

struct Key {
    bytes: Vec<u8>,
    id: i64,
}

struct Token {
    kind: String,
    id: i64,
    encoded: String,
    public_key: String,
    registration: String,
}

pub(super) struct Change {
    device: i64,
    key: Option<Key>,
    token: Option<Token>,
}

pub(super) struct Prepared<'a> {
    pub transaction: Transaction<'a>,
    pub event: Option<Value>,
    pub mobile_event: Option<Value>,
}

impl Change {
    pub fn from_form(form: &Form) -> Option<Self> {
        if form.value("method").is_some() {
            return None;
        }
        let device = serde_json::from_str(form.value("device_id")?).ok()?;
        let key = match (form.value("push_key"), form.value("push_key_id")) {
            (None, None) => None,
            (Some(encoded), Some(id)) => {
                let bytes = STANDARD.decode(encoded).ok()?;
                if bytes.len() != 33 || bytes[0] != b'1' {
                    return None;
                }
                Some(Key {
                    id: i64::from(serde_json::from_str::<u32>(id).ok()?),
                    bytes,
                })
            }
            _ => return None,
        };
        let token = match (
            form.value("token_kind"),
            form.value("token_id"),
            form.value("bouncer_public_key"),
            form.value("encrypted_push_registration"),
        ) {
            (None, None, None, None) => None,
            (
                Some(kind @ ("apns" | "fcm")),
                Some(encoded),
                Some(public_key),
                Some(registration),
            ) => {
                let id = i64::from_be_bytes(STANDARD.decode(encoded).ok()?.try_into().ok()?);
                Some(Token {
                    kind: kind.to_owned(),
                    id,
                    encoded: encoded.to_owned(),
                    public_key: public_key.to_owned(),
                    registration: registration.to_owned(),
                })
            }
            _ => return None,
        };
        if key.is_none() && token.is_none() {
            return None;
        }
        Some(Self { device, key, token })
    }

    pub async fn prepare<'a>(
        &self,
        transaction: Transaction<'a>,
        actor: i32,
    ) -> Result<Option<Prepared<'a>>, Error> {
        let Some(row) = transaction
            .query_opt(
                "SELECT push_key, push_key_id, push_token_id, pending_push_token_id,
                    push_token_kind, push_registration_error_code
             FROM zulip.zerver_device WHERE id=$1 AND user_id=$2 FOR UPDATE",
                &[&self.device, &actor],
            )
            .await?
        else {
            return Ok(None);
        };
        let prior_key_id: Option<i64> = row.try_get("push_key_id")?;
        let prior_key: Option<&[u8]> = row.try_get("push_key")?;
        let prior_token_id: Option<i64> = row.try_get("push_token_id")?;
        let prior_kind: Option<&str> = row.try_get("push_token_kind")?;
        let pending: Option<i64> = row.try_get("pending_push_token_id")?;
        let failed_registration: bool = row
            .try_get::<_, Option<&str>>("push_registration_error_code")?
            .is_some();
        let mut event = json!({"type":"device", "op":"update", "device_id":self.device});
        let mut mobile_event = None;
        if let Some(token) = self.token.as_ref() {
            if (!failed_registration && pending.is_some())
                || (self.key.is_none() && prior_key_id.is_none())
            {
                return Ok(None);
            }
            let same_key_and_kind = self.key.as_ref().is_none_or(|key| {
                prior_key_id == Some(key.id)
                    && prior_key == Some(key.bytes.as_slice())
                    && prior_kind == Some(token.kind.as_str())
            });
            if !failed_registration && prior_token_id == Some(token.id) && same_key_and_kind {
                return Ok(Some(Prepared {
                    transaction,
                    event: None,
                    mobile_event: None,
                }));
            }
            let timestamp: i64 = if let Some(key) = &self.key {
                event["push_key_id"] = json!(key.id);
                transaction.query_one(
                    "UPDATE zulip.zerver_device
                        SET push_key=$2, push_key_id=$3, pending_push_token_id=$4, push_token_kind=$5,
                            push_token_last_updated_timestamp=clock_timestamp(), push_registration_error_code=NULL
                      WHERE id=$1 RETURNING trunc(extract(epoch FROM push_token_last_updated_timestamp))::bigint",
                    &[&self.device, &key.bytes, &key.id, &token.id, &token.kind],
                ).await?.try_get(0)?
            } else {
                transaction.query_one(
                    "UPDATE zulip.zerver_device
                        SET pending_push_token_id=$2, push_token_last_updated_timestamp=clock_timestamp(),
                            push_registration_error_code=NULL
                      WHERE id=$1 RETURNING trunc(extract(epoch FROM push_token_last_updated_timestamp))::bigint",
                    &[&self.device, &token.id],
                ).await?.try_get(0)?
            };
            event["pending_push_token_id"] = json!(token.encoded);
            event["push_token_last_updated_timestamp"] = json!(timestamp);
            event["push_registration_error_code"] = Value::Null;
            mobile_event = Some(json!({"type":"register_push_device_to_bouncer", "payload":{
                "user_profile_id":actor, "device_id":self.device, "bouncer_public_key":token.public_key,
                "encrypted_push_registration":token.registration, "token_id_base64":token.encoded,
            }}));
        } else if let Some(key) = &self.key {
            if prior_key_id.is_none() {
                return Ok(None);
            }
            if prior_key_id == Some(key.id) && prior_key == Some(key.bytes.as_slice()) {
                return Ok(Some(Prepared {
                    transaction,
                    event: None,
                    mobile_event: None,
                }));
            }
            transaction
                .execute(
                    "UPDATE zulip.zerver_device SET push_key=$2, push_key_id=$3 WHERE id=$1",
                    &[&self.device, &key.bytes, &key.id],
                )
                .await?;
            event["push_key_id"] = json!(key.id);
        }
        Ok(Some(Prepared {
            transaction,
            event: Some(event),
            mobile_event,
        }))
    }
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let location = if browser {
        "@zulip_django_push_registration_web"
    } else {
        "@zulip_django_push_registration_api"
    };
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", location)],
    )
        .into_response()
}
