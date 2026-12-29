use std::{io, path::Path, sync::Arc};

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use rand::distr::{Alphanumeric, SampleString};
use serde::Deserialize;
use tokio::sync::Semaphore;
use tokio_postgres::{Client, Error, Row};

use crate::password_verification::{current_hash, supported_for_http};

use super::form::Form;

pub(super) use crate::password_verification::verify_django_encoded as verify;

pub(super) const PATH: &str = "/api/v1/fetch_api_key";
pub(super) const SESSION_PATH: &str = "/json/fetch_api_key";
pub(super) const FIELDS: &[&str] = &["username", "password", "client"];
pub(super) const SESSION_FIELDS: &[&str] = &["password", "client"];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Config {
    email_authentication: bool,
    custom_authentication_wrapper: bool,
    ldap_authentication: bool,
    default_argon2_hasher: bool,
    rate_limit_authenticate: bool,
    rate_limiting: bool,
    send_login_emails: bool,
    rules: Vec<(u64, u64)>,
    #[serde(default)]
    standalone: bool,
}

pub struct Policy {
    config: Config,
    hash_slots: Arc<Semaphore>,
    missing_account_hash: Option<String>,
}

pub(super) struct Account {
    pub id: i32,
    pub email: String,
    pub api_key: String,
    pub password_hash: String,
}

impl Policy {
    pub fn from_file(path: &Path) -> io::Result<Self> {
        Self::from_config(serde_json::from_slice(&std::fs::read(path)?)?)
    }

    pub(super) fn from_config(config: Config) -> io::Result<Self> {
        if config
            .rules
            .iter()
            .any(|&(window, limit)| window == 0 || limit == 0)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid password authentication rate limits",
            ));
        }
        let missing_account_hash = if config.standalone {
            if config.rules.is_empty() {
                return Err(io::Error::other(
                    "Standalone password authentication requires rate limits",
                ));
            }
            let dummy_password = Alphanumeric.sample_string(&mut rand::rng(), 32);
            let encoded =
                super::user_create_profile::hash_password(&dummy_password).ok_or_else(|| {
                    io::Error::other("Could not initialize standalone password authentication")
                })?;
            current_hash(&encoded)
                .ok_or_else(|| io::Error::other("Invalid standalone password hash"))?;
            Some(encoded)
        } else {
            None
        };
        Ok(Self {
            config,
            hash_slots: Arc::new(Semaphore::new(2)),
            missing_account_hash,
        })
    }

    pub(super) fn standalone(&self) -> bool {
        self.config.standalone
    }

    pub(super) fn missing_account_hash(&self) -> Option<&str> {
        self.missing_account_hash.as_deref()
    }

    pub(super) fn unsupported_request(&self) -> Response {
        if self.standalone() {
            (
                StatusCode::BAD_REQUEST,
                [(axum::http::header::CONTENT_TYPE, "application/json")],
                "{\"result\":\"error\",\"msg\":\"Expected an email address and password\",\"code\":\"BAD_REQUEST\"}\n",
            ).into_response()
        } else {
            django_fallback()
        }
    }

    pub(super) fn enabled(&self) -> bool {
        self.config.email_authentication
            && self.config.default_argon2_hasher
            && self.config.rate_limit_authenticate
            && self.config.rate_limiting
            && !self.config.custom_authentication_wrapper
            && !self.config.ldap_authentication
    }

    pub(super) fn rules(&self) -> &[(u64, u64)] {
        &self.config.rules
    }

    pub(super) async fn account(
        &self,
        db: &Client,
        realm: &str,
        email: &str,
    ) -> Result<Option<Account>, Error> {
        let Some(row) = db.query_opt(
            "SELECT u.id,u.delivery_email,u.api_key,u.password,u.enable_login_emails
             FROM zulip.zerver_userprofile u JOIN zulip.zerver_realm r ON r.id=u.realm_id
             WHERE r.string_id=$1 AND u.is_active AND NOT r.deactivated
               AND NOT u.is_bot AND NOT u.is_mirror_dummy AND upper(u.delivery_email::text)=upper($2)
               AND EXISTS (
                   SELECT 1 FROM zulip.zerver_realmauthenticationmethod m
                   WHERE m.realm_id=r.id AND m.name='Email'
               )",
            &[&realm, &email],
        ).await? else {
            return Ok(None);
        };
        self.decode_account(row)
    }

    pub(super) async fn session_account(
        &self,
        db: &Client,
        user_id: i32,
        realm_id: i32,
    ) -> Result<Option<Account>, Error> {
        let Some(row) = db
            .query_opt(
                "SELECT u.id,u.delivery_email,u.api_key,u.password,u.enable_login_emails
             FROM zulip.zerver_userprofile u JOIN zulip.zerver_realm r ON r.id=u.realm_id
             WHERE u.id=$1 AND r.id=$2 AND u.is_active AND NOT r.deactivated
               AND NOT u.is_bot AND NOT u.is_mirror_dummy
               AND EXISTS (
                   SELECT 1 FROM zulip.zerver_realmauthenticationmethod m
                   WHERE m.realm_id=r.id AND m.name='Email'
               )",
                &[&user_id, &realm_id],
            )
            .await?
        else {
            return Ok(None);
        };
        self.decode_account(row)
    }

    fn decode_account(&self, row: Row) -> Result<Option<Account>, Error> {
        let django_hash: &str = row.try_get("password")?;
        if !supported_for_http(django_hash, self.standalone()) {
            return Ok(None);
        }
        if self.config.send_login_emails && row.try_get::<_, bool>("enable_login_emails")? {
            return Ok(None);
        }
        Ok(Some(Account {
            id: row.try_get("id")?,
            email: row.try_get("delivery_email")?,
            api_key: row.try_get("api_key")?,
            password_hash: django_hash.to_owned(),
        }))
    }

    pub(super) fn verification_slot(&self) -> Option<tokio::sync::OwnedSemaphorePermit> {
        self.hash_slots.clone().try_acquire_owned().ok()
    }

    pub(super) fn sends_login_emails(&self) -> bool {
        self.config.send_login_emails
    }
}

pub(super) fn credentials(form: &Form, allows_usernames: bool) -> Option<(&str, &str)> {
    let username = form.value("username")?;
    let password = form.post_value("password")?;
    if form.value("method").is_some()
        || password.is_empty()
        || password.len() > 4096
        || username.len() > 320
        || !(standard_email(username)
            || allows_usernames
                && !username.is_empty()
                && username == username.trim()
                && !username.chars().any(char::is_control))
    {
        return None;
    }
    Some((username, password))
}

pub(super) use crate::account_identity::standard_email;

pub(super) fn django_fallback() -> Response {
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", "@zulip_django_password_api_key")],
    )
        .into_response()
}

pub(super) fn session_fallback() -> Response {
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", "@zulip_django_session_api_key")],
    )
        .into_response()
}
