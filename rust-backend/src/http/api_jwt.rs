use std::{collections::HashMap, io, path::Path, time::SystemTime};

use axum::{
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::json;
use tokio_postgres::{Client, Error};

use super::form::Form;
use crate::api_jwt_token::{self, Claims};

pub(super) const PATH: &str = "/api/v1/jwt/fetch_api_key";
pub(super) const FIELDS: &[&str] = &["token", "client", "include_profile"];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    dummy_backend_enabled: bool,
    custom_authentication_wrapper: bool,
    send_login_emails: bool,
    keys: HashMap<String, Key>,
    #[serde(skip)]
    native_realm: Option<i32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Key {
    key: String,
    algorithms: Vec<String>,
}

pub(super) struct Account {
    pub id: i32,
    pub realm: i32,
    pub email: String,
    pub api_key: String,
}

pub(super) enum Authentication {
    Account(Account),
    Rejected(Rejection),
}

pub(super) enum Rejection {
    InvalidRequest,
    InvalidOrganization,
    Unconfigured,
    MissingToken,
    InvalidToken,
    MissingEmail,
    AccountUnavailable,
    Unavailable,
    Unsupported,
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

    pub(super) fn native(realm: String, id: i32, key: String, send_login_emails: bool) -> Self {
        Self {
            dummy_backend_enabled: true,
            custom_authentication_wrapper: false,
            send_login_emails,
            keys: HashMap::from([(
                realm,
                Key {
                    key,
                    algorithms: vec!["HS256".to_owned()],
                },
            )]),
            native_realm: Some(id),
        }
    }

    pub(super) fn reject(&self, rejection: Rejection, language: &str) -> Response {
        if self.native_realm.is_none() {
            return django_fallback();
        }
        let (status, msg) = match rejection {
            Rejection::InvalidRequest => (StatusCode::BAD_REQUEST, "Invalid JWT sign-in request"),
            Rejection::InvalidOrganization => (StatusCode::BAD_REQUEST, "Invalid organization"),
            Rejection::Unconfigured => (
                StatusCode::BAD_REQUEST,
                "JWT authentication is not enabled for this organization",
            ),
            Rejection::MissingToken => (
                StatusCode::BAD_REQUEST,
                "No JSON web token passed in request",
            ),
            Rejection::InvalidToken => (StatusCode::BAD_REQUEST, "Bad JSON web token"),
            Rejection::MissingEmail => (
                StatusCode::BAD_REQUEST,
                "No email specified in JSON web token claims",
            ),
            Rejection::AccountUnavailable => (
                StatusCode::FORBIDDEN,
                "An active account is required for JWT sign-in.",
            ),
            Rejection::Unavailable => (StatusCode::SERVICE_UNAVAILABLE, "Service unavailable"),
            Rejection::Unsupported => (
                StatusCode::NOT_IMPLEMENTED,
                "JWT API-key exchange does not support this request.",
            ),
        };
        (
            status,
            [
                (header::CONTENT_TYPE, "application/json"),
                (header::CONTENT_LANGUAGE, language),
                (header::CACHE_CONTROL, "no-store"),
            ],
            json!({"result": "error", "msg": msg}).to_string(),
        )
            .into_response()
    }

    pub(super) async fn authenticate(
        &self,
        db: &Client,
        subdomain: &str,
        token: &str,
    ) -> Result<Authentication, Error> {
        if !self.dummy_backend_enabled || self.custom_authentication_wrapper {
            return Ok(Authentication::Rejected(Rejection::Unsupported));
        }
        let Some(key) = self
            .keys
            .get(subdomain)
            .filter(|key| key.algorithms == ["HS256"])
        else {
            return Ok(Authentication::Rejected(Rejection::Unconfigured));
        };
        let email = match api_jwt_token::authenticate(token, key.key.as_bytes(), SystemTime::now())
        {
            Claims::Authenticated(email) => email,
            Claims::MissingEmail => return Ok(Authentication::Rejected(Rejection::MissingEmail)),
            Claims::Invalid | Claims::Delegate => {
                return Ok(Authentication::Rejected(Rejection::InvalidToken));
            }
        };
        let Some(row) = db.query_opt(
            "SELECT u.id,u.realm_id,u.delivery_email,u.api_key,u.enable_login_emails FROM zulip.zerver_userprofile u
             JOIN zulip.zerver_realm r ON r.id=u.realm_id
             WHERE r.string_id=$1 AND ($3::integer IS NULL OR r.id=$3)
               AND u.is_active AND NOT r.deactivated
               AND NOT u.is_bot AND NOT u.is_mirror_dummy AND upper(u.delivery_email::text)=upper($2)",
            &[&subdomain,&email,&self.native_realm],
        ).await? else { return Ok(Authentication::Rejected(Rejection::AccountUnavailable)); };
        if self.send_login_emails && row.try_get::<_, bool>("enable_login_emails")? {
            return Ok(Authentication::Rejected(Rejection::Unsupported));
        }
        Ok(Authentication::Account(Account {
            id: row.try_get("id")?,
            realm: row.try_get("realm_id")?,
            email: row.try_get("delivery_email")?,
            api_key: row.try_get("api_key")?,
        }))
    }
}

impl Policy {
    pub(super) fn parse<'a>(&self, form: &'a Form) -> Result<(&'a str, bool), Rejection> {
        if form.value("method").is_some() {
            return Err(Rejection::Unsupported);
        }
        let include_profile = form
            .json_bool("include_profile")
            .map_err(|_| Rejection::InvalidRequest)?
            .unwrap_or(false);
        if include_profile && self.native_realm.is_none() {
            return Err(Rejection::Unsupported);
        }
        let token = form
            .value("token")
            .filter(|token| !token.is_empty())
            .ok_or(Rejection::MissingToken)?;
        Ok((token, include_profile))
    }
}

pub(super) fn django_fallback() -> Response {
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", "@zulip_django_api_jwt")],
    )
        .into_response()
}
