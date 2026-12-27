use std::fmt::Write as _;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use ctutils::CtEq;
use tokio_postgres::{Error, Transaction};

use crate::attachment_access::{MESSAGE_ACCESS_SQL, REFRESH_SCHEDULED_UPLOADS_SQL};
use crate::django_signing::base62;

use super::{database::postgres_sql, session::Sessions};

pub(super) const PATH: &str = "/api/v1/user_uploads/{realm_id}/{*filename}";
pub(super) const SESSION_PATH: &str = "/json/user_uploads/{realm_id}/{*filename}";

pub(super) enum Access {
    Missing,
    Forbidden,
    Allowed,
}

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

    pub fn from_temporary_link(
        token: &str,
        filename: &str,
        sessions: &Sessions,
        now: SystemTime,
    ) -> Option<Self> {
        // The signed value contains a path of up to 512 bytes, two separators,
        // a base62 timestamp of up to 11 bytes, and a 43-byte signature.
        if token.len() > 2 * (512 + 2 + 11 + 43) || !token.len().is_multiple_of(2) {
            return None;
        }
        let bytes = token
            .as_bytes()
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| Some((hex_digit(pair[0])? << 4) | hex_digit(pair[1])?))
            .collect::<Option<Vec<_>>>()?;
        let decoded = std::str::from_utf8(&bytes).ok()?;
        let (signed_path, signature) = decoded.rsplit_once(':')?;
        let (path, timestamp) = signed_path.rsplit_once(':')?;
        let expected = sessions.sign_upload(signed_path);
        if !bool::from(expected.as_bytes().ct_eq(signature.as_bytes())) {
            return None;
        }
        let age = now
            .duration_since(UNIX_EPOCH)
            .ok()?
            .as_secs()
            .checked_sub(decode_timestamp(timestamp)?)?;
        // Match Django's default SIGNED_ACCESS_TOKEN_VALIDITY_IN_SECONDS.
        if age > 60 || path.rsplit_once('/')?.1 != filename {
            return None;
        }
        Self::from_path_id(path)
    }

    pub fn path_id(&self) -> &str {
        &self.path_id
    }

    pub async fn check_access(
        &self,
        tx: &Transaction<'_>,
        actor: i32,
        realm: i32,
    ) -> Result<Access, Error> {
        let Some(row) = tx.query_opt(
            "SELECT u.role FROM zulip.zerver_userprofile u JOIN zulip.zerver_realm r
               ON r.id=u.realm_id WHERE u.id=$1 AND u.realm_id=$2 AND u.is_active AND NOT r.deactivated
               FOR KEY SHARE OF u, r",
            &[&actor, &realm],
        ).await? else { return Ok(Access::Forbidden); };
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
        ).await? else { return Ok(Access::Missing); };
        if row.try_get::<_, i32>("owner_id")? == actor
            || !guest
                && row.try_get::<_, i32>("realm_id")? == realm
                && row.try_get::<_, bool>("is_realm_public")?
        {
            return Ok(Access::Allowed);
        }
        let id: i64 = row.try_get("id")?;
        let allowed: bool = tx
            .query_one(
                &postgres_sql(MESSAGE_ACCESS_SQL),
                &[&id, &actor, &guest, &2_i16],
            )
            .await?
            .try_get(0)?;
        Ok(if allowed {
            Access::Allowed
        } else {
            Access::Forbidden
        })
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

fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn decode_timestamp(value: &str) -> Option<u64> {
    if value.is_empty() {
        return None;
    }
    value.bytes().try_fold(0_u64, |total, byte| {
        let digit = match byte {
            b'0'..=b'9' => byte - b'0',
            b'A'..=b'Z' => byte - b'A' + 10,
            b'a'..=b'z' => byte - b'a' + 36,
            _ => return None,
        };
        total.checked_mul(62)?.checked_add(u64::from(digit))
    })
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let target = if browser {
        "@zulip_django_attachment_url_web"
    } else {
        "@zulip_django_attachment_url_api"
    };
    (StatusCode::NOT_IMPLEMENTED, [("x-accel-redirect", target)]).into_response()
}
