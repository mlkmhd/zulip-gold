use std::{collections::HashMap, io, path::Path};

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
use tokio_postgres::{Client, Error};

pub(super) const PATH: &str = "/api/v1/dev_list_users";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    development: bool,
    production: bool,
    dev_auth_backend: bool,
    realm_urls: HashMap<i32, String>,
}

impl Policy {
    pub fn from_file(path: &Path) -> io::Result<Self> {
        let policy: Self = serde_json::from_slice(&std::fs::read(path)?)?;
        if !policy.development
            || policy.production
            || policy
                .realm_urls
                .values()
                .any(|url| super::video_call_create::origin(url).is_none())
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Development user listing requires development settings",
            ));
        }
        Ok(policy)
    }

    pub(super) fn authentication_enabled(&self) -> bool {
        self.dev_auth_backend
    }

    pub(super) async fn user_list(&self, db: &Client) -> Result<Option<Users>, Error> {
        let rows = db
            .query(
                "WITH users AS MATERIALIZED (
                SELECT role, realm_id, email, delivery_email,
                    email::text LIKE 'extrauser%' AS extra
                FROM zulip.zerver_userprofile WHERE is_active AND NOT is_bot
             ), chosen AS (
                SELECT * FROM users WHERE NOT extra
                UNION ALL
                (SELECT * FROM users WHERE extra ORDER BY email LIMIT 10)
             )
             SELECT role, realm_id, delivery_email FROM chosen ORDER BY extra, email",
                &[],
            )
            .await?;
        let mut result = Users {
            direct_admins: Vec::new(),
            direct_users: Vec::new(),
        };
        for row in rows {
            let realm: i32 = row.try_get("realm_id")?;
            let Some(realm_url) = self.realm_urls.get(&realm) else {
                return Ok(None);
            };
            let item = User {
                email: row.try_get("delivery_email")?,
                realm_url: realm_url.clone(),
            };
            let role: i16 = row.try_get("role")?;
            if matches!(role, 100 | 200) {
                result.direct_admins.push(item);
            } else {
                result.direct_users.push(item);
            }
        }
        Ok(Some(result))
    }
}

#[derive(Serialize)]
struct User {
    email: String,
    realm_url: String,
}

#[derive(Serialize)]
pub(super) struct Users {
    direct_admins: Vec<User>,
    direct_users: Vec<User>,
}

pub(super) fn django_fallback() -> Response {
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", "@zulip_django_dev_user_list")],
    )
        .into_response()
}

struct Listener {
    database: super::database::Database,
    locales: super::locale::Locales,
    policy: Policy,
}

pub async fn router(
    database: &str,
    policy: &Path,
    locale_dir: &Path,
) -> Result<axum::Router, Box<dyn std::error::Error>> {
    let policy = Policy::from_file(policy)?;
    let listener = std::sync::Arc::new(Listener {
        database: super::database::Database::connect(database, true).await?,
        locales: super::locale::Locales::load(locale_dir)?,
        policy,
    });
    Ok(axum::Router::new()
        .route(PATH, axum::routing::any(serve))
        .with_state(listener))
}

async fn serve(
    axum::extract::State(listener): axum::extract::State<std::sync::Arc<Listener>>,
    method: axum::http::Method,
    headers: axum::http::HeaderMap,
) -> Response {
    use axum::http::header;
    use serde_json::json;

    if method != axum::http::Method::GET && method != axum::http::Method::HEAD {
        return django_fallback();
    }
    let language = super::locale::Locales::for_request(&headers);
    let policy = &listener.policy;
    let (status, value) = if !policy.authentication_enabled() {
        (
            StatusCode::BAD_REQUEST,
            json!({
                "result":"error", "msg":listener.locales.gettext(language, "DevAuthBackend not enabled."),
                "code":"BAD_REQUEST",
            }),
        )
    } else {
        let Ok(db) = listener.database.client().await else {
            return django_fallback();
        };
        let Ok(Some(users)) = policy.user_list(&db).await else {
            return django_fallback();
        };
        (
            StatusCode::OK,
            json!({
                "result":"success", "msg":"", "direct_admins":users.direct_admins, "direct_users":users.direct_users,
            }),
        )
    };
    let body = serde_json::to_string(&value).expect("development directory serializes") + "\n";
    (
        status,
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::CONTENT_LANGUAGE, language),
            (header::VARY, "Accept-Language, Cookie"),
        ],
        body,
    )
        .into_response()
}
