use axum::{
    http::{Method, StatusCode},
    response::{IntoResponse, Response},
};
use tokio_postgres::{Error, Transaction};

use super::form::Form;

pub(super) const ANDROID_PATH: &str = "/api/v1/users/me/android_gcm_reg_id";
pub(super) const ANDROID_SESSION_PATH: &str = "/json/users/me/android_gcm_reg_id";
pub(super) const APPLE_PATH: &str = "/api/v1/users/me/apns_device_token";
pub(super) const APPLE_SESSION_PATH: &str = "/json/users/me/apns_device_token";

#[derive(Clone, Copy)]
enum Kind {
    Apple,
    Android,
}

impl Kind {
    fn id(self) -> i16 {
        match self {
            Self::Apple => 1,
            Self::Android => 2,
        }
    }
}

pub(super) struct Change {
    kind: Kind,
    pub add: bool,
    token: String,
    app_id: Option<String>,
}

impl Change {
    pub fn from_form(path: &str, method: &Method, form: &Form) -> Option<Self> {
        if form.value("method").is_some() {
            return None;
        }
        let kind = match path {
            ANDROID_PATH | ANDROID_SESSION_PATH => Kind::Android,
            APPLE_PATH | APPLE_SESSION_PATH => Kind::Apple,
            _ => return None,
        };
        let add = *method == Method::POST;
        let app_id = match (kind, add) {
            (Kind::Apple, true) => {
                let value = form.value("appid")?;
                if value.is_empty()
                    || !value
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-'))
                {
                    return None;
                }
                Some(value.to_owned())
            }
            _ => None,
        };
        let token = form.value("token")?;
        if token.is_empty()
            || token.chars().count() > 4096
            || token.contains('\0')
            || (matches!(kind, Kind::Apple) && !valid_hex(token))
        {
            return None;
        }
        Some(Self {
            kind,
            add,
            token: token.to_owned(),
            app_id,
        })
    }

    pub fn activity_name(&self) -> &'static str {
        match (self.kind, self.add) {
            (Kind::Apple, true) => "add_apns_device_token",
            (Kind::Apple, false) => "remove_apns_device_token",
            (Kind::Android, true) => "add_android_reg_id",
            (Kind::Android, false) => "remove_android_reg_id",
        }
    }

    pub fn fields(&self) -> &'static [&'static str] {
        if self.app_id.is_some() {
            &["client", "token", "appid"]
        } else {
            &["client", "token"]
        }
    }

    pub async fn apply(&self, tx: &Transaction<'_>, actor: i32) -> Result<bool, Error> {
        if self.add {
            // Duplicate registration keeps the original token spelling, app ID and date.
            tx.execute(
                "INSERT INTO zulip.zerver_pushdevicetoken (user_id, kind, token, last_updated, ios_app_id)
                 VALUES ($1, $2, $3, clock_timestamp(), $4) ON CONFLICT DO NOTHING",
                &[&actor, &self.kind.id(), &self.token, &self.app_id],
            ).await?;
            return Ok(true);
        }
        let statement = match self.kind {
            Kind::Apple => {
                "DELETE FROM zulip.zerver_pushdevicetoken WHERE user_id = $1 AND kind = 1 AND lower(token) = lower($2::text)"
            }
            Kind::Android => {
                "DELETE FROM zulip.zerver_pushdevicetoken WHERE user_id = $1 AND kind = 2 AND token = $2"
            }
        };
        Ok(tx.execute(statement, &[&actor, &self.token]).await? == 1)
    }
}

fn valid_hex(token: &str) -> bool {
    // Python bytes.fromhex accepts ASCII whitespace between complete pairs.
    let mut digits = token.bytes();
    while let Some(first) = digits.find(|byte| !matches!(byte, b' ' | b'\t'..=b'\r')) {
        if !first.is_ascii_hexdigit() || !digits.next().is_some_and(|byte| byte.is_ascii_hexdigit())
        {
            return false;
        }
    }
    true
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let location = if browser {
        "@zulip_django_push_token_web"
    } else {
        "@zulip_django_push_token_api"
    };
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", location)],
    )
        .into_response()
}
