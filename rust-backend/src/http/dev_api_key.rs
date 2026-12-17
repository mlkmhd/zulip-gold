use std::{
    io,
    path::{Path, PathBuf},
};

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use tokio_postgres::{Error, Transaction};

use super::{form::Form, session::Sessions, user_settings_write::UserCache};

pub(super) const PATH: &str = "/api/v1/dev_fetch_api_key";
pub(super) const FIELDS: &[&str] = &["username", "client"];
pub(super) const BACKEND: &str = "zproject.backends.ZulipDummyBackend";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    development: bool,
    production: bool,
    dev_auth_backend: bool,
    custom_authentication_wrapper: bool,
    two_factor_authentication: bool,
    send_login_emails: bool,
    compatible_cookies: bool,
    session_engine: String,
    pub(super) session_age: u32,
    pub(super) cache_manifest: PathBuf,
}

pub(super) struct Account {
    pub id: i32,
    pub email: String,
    pub api_key: String,
    pub password: String,
    pub cache: UserCache,
}

impl Policy {
    pub fn from_file(path: &Path) -> io::Result<Self> {
        let settings: Self = serde_json::from_slice(&std::fs::read(path)?)?;
        if !settings.development || settings.production || settings.session_age == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Development login requires development settings",
            ));
        }
        Ok(settings)
    }

    pub(super) fn enabled(&self, sessions: &Sessions) -> bool {
        self.dev_auth_backend
            && !self.custom_authentication_wrapper
            && !self.two_factor_authentication
            && self.compatible_cookies
            && sessions.allows_backend(BACKEND)
            && matches!(
                self.session_engine.as_str(),
                "django.contrib.sessions.backends.db"
                    | "django.contrib.sessions.backends.cached_db"
                    | "zerver.lib.safe_session_cached_db"
            )
    }

    pub(super) async fn lock_account(
        &self,
        tx: &Transaction<'_>,
        subdomain: &str,
        email: &str,
    ) -> Result<Option<Account>, Error> {
        let Some(row) = tx.query_opt(
            "SELECT u.id,u.email,u.delivery_email,u.api_key,u.password,u.realm_id,u.enable_login_emails
             FROM zulip.zerver_userprofile u JOIN zulip.zerver_realm r ON r.id=u.realm_id
             WHERE r.string_id=$1 AND u.is_active AND NOT r.deactivated
               AND NOT u.is_bot AND NOT u.is_mirror_dummy AND upper(u.delivery_email::text)=upper($2)
               AND EXISTS (
                   SELECT 1 FROM zulip.zerver_realmauthenticationmethod m
                   WHERE m.realm_id=r.id AND m.name='Dev'
               )
             FOR NO KEY UPDATE OF u",
            &[&subdomain, &email],
        ).await? else {
            return Ok(None);
        };
        if self.send_login_emails && row.try_get::<_, bool>("enable_login_emails")? {
            return Ok(None);
        }
        let id = row.try_get("id")?;
        let delivery: String = row.try_get("delivery_email")?;
        let api_key: String = row.try_get("api_key")?;
        let cache = UserCache::from_keys(UserCache::profile_keys(
            id,
            row.try_get("realm_id")?,
            row.try_get("email")?,
            &delivery,
            &api_key,
        ));
        Ok(Some(Account {
            id,
            email: delivery,
            api_key,
            password: row.try_get("password")?,
            cache,
        }))
    }
}

pub(super) fn username(form: &Form) -> Option<&str> {
    if form.value("method").is_some() {
        return None;
    }
    let email = form.post_value("username")?;
    super::password_api_key::standard_email(email).then_some(email)
}

pub(super) fn django_fallback() -> Response {
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", "@zulip_django_dev_api_key")],
    )
        .into_response()
}
