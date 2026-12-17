use std::{collections::HashMap, io, path::Path, time::SystemTime};

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use tokio_postgres::{Client, Error};

use super::{
    api_jwt_token::{self, Claims},
    form::Form,
};

pub(super) const PATH: &str = "/api/v1/jwt/fetch_api_key";
pub(super) const FIELDS: &[&str] = &["token", "client", "include_profile"];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    dummy_backend_enabled: bool,
    custom_authentication_wrapper: bool,
    send_login_emails: bool,
    keys: HashMap<String, Key>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Key {
    key: String,
    algorithms: Vec<String>,
}

pub(super) struct Account {
    pub id: i32,
    pub email: String,
    pub api_key: String,
}

impl Policy {
    pub fn from_file(path: &Path) -> io::Result<Self> {
        let settings: Self = serde_json::from_slice(&std::fs::read(path)?)?;
        if settings.keys.is_empty() || settings.keys.values().any(|key| key.key.is_empty()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "JWT API-key exchange requires configured realm keys",
            ));
        }
        Ok(settings)
    }

    pub(super) async fn authenticate(
        &self,
        db: &Client,
        subdomain: &str,
        token: &str,
    ) -> Result<Option<Account>, Error> {
        if !self.dummy_backend_enabled || self.custom_authentication_wrapper {
            return Ok(None);
        }
        let Some(key) = self
            .keys
            .get(subdomain)
            .filter(|key| key.algorithms == ["HS256"])
        else {
            return Ok(None);
        };
        let Claims::Authenticated(email) =
            api_jwt_token::authenticate(token, key.key.as_bytes(), SystemTime::now())
        else {
            return Ok(None);
        };
        let Some(row) = db.query_opt(
            "SELECT u.id,u.delivery_email,u.api_key,u.enable_login_emails FROM zulip.zerver_userprofile u
             JOIN zulip.zerver_realm r ON r.id=u.realm_id
             WHERE r.string_id=$1 AND u.is_active AND NOT r.deactivated
               AND NOT u.is_bot AND NOT u.is_mirror_dummy AND upper(u.delivery_email::text)=upper($2)",
            &[&subdomain,&email],
        ).await? else { return Ok(None); };
        if self.send_login_emails && row.try_get::<_, bool>("enable_login_emails")? {
            return Ok(None);
        }
        Ok(Some(Account {
            id: row.try_get("id")?,
            email: row.try_get("delivery_email")?,
            api_key: row.try_get("api_key")?,
        }))
    }
}

pub(super) fn token(form: &Form) -> Option<&str> {
    if form.value("method").is_some() || form.json_bool("include_profile").ok()?.unwrap_or(false) {
        return None;
    }
    form.value("token").filter(|token| !token.is_empty())
}

pub(super) fn django_fallback() -> Response {
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", "@zulip_django_api_jwt")],
    )
        .into_response()
}
