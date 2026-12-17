use std::{io, path::Path, sync::Arc};

use argon2::{Argon2, PasswordHash, PasswordVerifier};
use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use base64::{Engine as _, engine::general_purpose::STANDARD_NO_PAD};
use serde::Deserialize;
use tokio::sync::Semaphore;
use tokio_postgres::{Client, Error, Row};

use super::form::Form;

pub(super) const PATH: &str = "/api/v1/fetch_api_key";
pub(super) const SESSION_PATH: &str = "/json/fetch_api_key";
pub(super) const FIELDS: &[&str] = &["username", "password", "client"];
pub(super) const SESSION_FIELDS: &[&str] = &["password", "client"];
const PARAMETERS: &str = "$argon2id$v=19$m=102400,t=2,p=8$";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    email_authentication: bool,
    custom_authentication_wrapper: bool,
    ldap_authentication: bool,
    default_argon2_hasher: bool,
    rate_limit_authenticate: bool,
    rate_limiting: bool,
    send_login_emails: bool,
    rules: Vec<(u64, u64)>,
}

pub struct Policy {
    config: Config,
    hash_slots: Arc<Semaphore>,
}

pub(super) struct Account {
    pub id: i32,
    pub email: String,
    pub api_key: String,
    pub password_hash: String,
}

impl Policy {
    pub fn from_file(path: &Path) -> io::Result<Self> {
        let config: Config = serde_json::from_slice(&std::fs::read(path)?)?;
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
        Ok(Self {
            config,
            hash_slots: Arc::new(Semaphore::new(2)),
        })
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
        let Some(password_hash) = current_hash(django_hash) else {
            return Ok(None);
        };
        if self.config.send_login_emails && row.try_get::<_, bool>("enable_login_emails")? {
            return Ok(None);
        }
        Ok(Some(Account {
            id: row.try_get("id")?,
            email: row.try_get("delivery_email")?,
            api_key: row.try_get("api_key")?,
            password_hash: password_hash.to_owned(),
        }))
    }

    pub(super) fn verification_slot(&self) -> Option<tokio::sync::OwnedSemaphorePermit> {
        self.hash_slots.clone().try_acquire_owned().ok()
    }
}

fn current_hash(django_hash: &str) -> Option<&str> {
    let phc = django_hash.strip_prefix("argon2")?;
    let (salt, digest) = phc.strip_prefix(PARAMETERS)?.split_once('$')?;
    let salt = STANDARD_NO_PAD.decode(salt).ok()?;
    // Django's default salt generator produces 22 alphanumeric characters.
    // Older salts and rows that require rehashing use Django.
    if salt.len() < 22
        || !salt.iter().all(u8::is_ascii_alphanumeric)
        || STANDARD_NO_PAD.decode(digest).ok()?.len() != 32
    {
        return None;
    }
    PasswordHash::new(phc).ok()?;
    Some(phc)
}

pub(super) fn verify(password: &str, hash: &str) -> bool {
    PasswordHash::new(hash).is_ok_and(|hash| {
        Argon2::default()
            .verify_password(password.as_bytes(), &hash)
            .is_ok()
    })
}

pub(super) fn credentials(form: &Form) -> Option<(&str, &str)> {
    let email = form.value("username")?;
    let password = form.post_value("password")?;
    if form.value("method").is_some()
        || password.is_empty()
        || password.len() > 4096
        || email.len() > 320
    {
        return None;
    }
    standard_email(email).then_some((email, password))
}

pub(super) fn standard_email(email: &str) -> bool {
    let Some((local, domain)) = email.split_once('@') else {
        return false;
    };
    let valid_local = local.split('.').all(|word| {
        !word.is_empty()
            && word
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-/=?^_`{|}~".contains(&b))
    });
    let valid_domain = domain.contains('.')
        && domain.split('.').all(|word| {
            !word.is_empty()
                && word.len() <= 63
                && !word.starts_with('-')
                && !word.ends_with('-')
                && word.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        });
    email.len() <= 320 && valid_local && valid_domain
}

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
