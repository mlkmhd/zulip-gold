use std::fmt::Write as _;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use tokio_postgres::{Error, Transaction};

use crate::attachment_access::{MESSAGE_ACCESS_SQL, REFRESH_SCHEDULED_UPLOADS_SQL};

use super::{database::postgres_sql, session::Sessions};

pub(super) const PATH: &str = "/api/v1/user_uploads/{realm_id}/{*filename}";
pub(super) const SESSION_PATH: &str = "/json/user_uploads/{realm_id}/{*filename}";

pub(super) struct Selection {
    path_id: String,
}

impl Selection {
    pub fn from_uri_path(path: &str) -> Option<Self> {
        let path = path
            .strip_prefix("/api/v1/user_uploads/")
            .or_else(|| path.strip_prefix("/json/user_uploads/"))?;
        Self::from_path_id(path)
    }

    pub fn from_path_id(path: &str) -> Option<Self> {
        let (realm_id, filename) = path.split_once('/')?;
        if realm_id.is_empty()
            || !realm_id.bytes().all(|byte| byte.is_ascii_digit())
            || filename.split('/').any(|part| {
                part.is_empty()
                    || matches!(part, "." | "..")
                    || !part.bytes().all(|byte| {
                        byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.')
                    })
            })
        {
            return None;
        }
        let path_id = format!("{realm_id}/{filename}");
        (path_id.len() <= 512).then_some(Self { path_id })
    }

    pub fn path_id(&self) -> &str {
        &self.path_id
    }

    pub async fn check_access(
        &self,
        tx: &Transaction<'_>,
        actor: i32,
        realm: i32,
    ) -> Result<bool, Error> {
        let Some(row) = tx.query_opt(
            "SELECT u.role FROM zulip.zerver_userprofile u JOIN zulip.zerver_realm r
               ON r.id=u.realm_id WHERE u.id=$1 AND u.realm_id=$2 AND u.is_active AND NOT r.deactivated
               FOR KEY SHARE OF u, r",
            &[&actor, &realm],
        ).await? else { return Ok(false); };
        let guest = row.try_get::<_, i16>(0)? == 600;
        let paths = &[self.path_id.as_str()][..];
        tx.execute(
            &postgres_sql(REFRESH_SCHEDULED_UPLOADS_SQL),
            &[&realm, &paths],
        )
        .await?;
        let Some(row) = tx.query_opt(
            "SELECT id,owner_id,realm_id,is_realm_public FROM zulip.zerver_attachment WHERE path_id=$1 FOR KEY SHARE",
            &[&self.path_id],
        ).await? else { return Ok(false); };
        if row.try_get::<_, i32>("owner_id")? == actor
            || !guest
                && row.try_get::<_, i32>("realm_id")? == realm
                && row.try_get::<_, bool>("is_realm_public")?
        {
            return Ok(true);
        }
        let id: i64 = row.try_get("id")?;
        tx.query_one(
            &postgres_sql(MESSAGE_ACCESS_SQL),
            &[&id, &actor, &guest, &2_i16],
        )
        .await?
        .try_get(0)
    }

    pub fn sign(&self, sessions: &Sessions, now: SystemTime) -> Option<String> {
        let timestamp = base62(now.duration_since(UNIX_EPOCH).ok()?.as_secs());
        let signed_path = format!("{}:{timestamp}", self.path_id);
        let signature = sessions.sign_upload(&signed_path);
        let mut token = String::new();
        for byte in signed_path.bytes().chain(*b":").chain(signature.bytes()) {
            write!(&mut token, "{byte:02X}").expect("writing to String cannot fail");
        }
        let filename = self.path_id.rsplit('/').next().expect("validated path");
        Some(format!("/user_uploads/temporary/{token}/{filename}"))
    }
}

pub(super) fn base62(mut timestamp: u64) -> String {
    const ALPHABET: &[u8; 62] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
    let mut reversed = Vec::new();
    loop {
        reversed.push(char::from(ALPHABET[(timestamp % 62) as usize]));
        timestamp /= 62;
        if timestamp == 0 {
            return reversed.into_iter().rev().collect();
        }
    }
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let target = if browser {
        "@zulip_django_attachment_url_web"
    } else {
        "@zulip_django_attachment_url_api"
    };
    (StatusCode::NOT_IMPLEMENTED, [("x-accel-redirect", target)]).into_response()
}
