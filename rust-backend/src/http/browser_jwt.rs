use std::{
    error::Error,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::SystemTime,
};

use axum::{
    Router,
    body::to_bytes,
    extract::{Request, State},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::post,
};
use serde::Deserialize;

use crate::api_jwt_token::{self, Claims};

use super::{
    ActivityConfig, SessionConfig,
    activity::{ActivityPublisher, client_name},
    api_key_write::CacheManifest,
    database::Database,
    form::Form,
    locale::Locales,
    session::{SessionCache, Sessions},
    user_settings_write::UserCache,
    video_call_create::origin,
};

const PATH: &str = "/accounts/login/jwt/";
pub(super) const BACKEND: &str = "zproject.backends.ZulipDummyBackend";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Policy {
    origin: String,
    realm_id: i32,
    realm_subdomain: String,
    session_age: u32,
    session_cookie_name: String,
    csrf_cookie_name: String,
    cache_manifest: PathBuf,
    session_cache: Option<SessionCache>,
    jwt_key: String,
    send_login_emails: bool,
}

struct BrowserJwt {
    database: Database,
    sessions: Sessions,
    cache: CacheManifest,
    session_cache: Option<SessionCache>,
    activity: ActivityPublisher,
    host: HeaderValue,
    origin: String,
    realm_id: i32,
    realm_subdomain: String,
    session_age: u32,
    jwt_key: String,
    send_login_emails: bool,
}

pub async fn router(
    database: &str,
    session: SessionConfig<'_>,
    activity: ActivityConfig<'_>,
    policy: &Path,
) -> Result<Router, Box<dyn Error>> {
    let policy: Policy = serde_json::from_slice(&fs::read(policy)?)?;
    let Some(host) = policy.origin.strip_prefix("https://") else {
        return Err("Browser JWT login requires a canonical HTTPS organization origin".into());
    };
    if origin(&policy.origin).as_deref() != Some(&policy.origin)
        || policy.realm_id <= 0
        || policy.realm_subdomain.is_empty()
        || policy.session_age == 0
        || policy.session_cookie_name != session.cookie_name
        || policy.csrf_cookie_name != session.csrf_cookie_name
        || policy.jwt_key.is_empty()
    {
        return Err("Invalid browser JWT login policy".into());
    }
    let sessions = Sessions::new(session)?;
    if !sessions.allows_backend(BACKEND) {
        return Err("Browser JWT login requires the standard Zulip dummy backend".into());
    }
    if let Some(cache) = &policy.session_cache {
        cache.validate()?;
    }
    let state = Arc::new(BrowserJwt {
        database: Database::connect(database, false).await?,
        sessions,
        cache: CacheManifest::load(&policy.cache_manifest)?,
        session_cache: policy.session_cache,
        activity: ActivityPublisher::connect(
            activity,
            false,
            false,
            false,
            None,
            None,
            (false, false),
        )
        .await?,
        host: host.parse()?,
        origin: policy.origin,
        realm_id: policy.realm_id,
        realm_subdomain: policy.realm_subdomain,
        session_age: policy.session_age,
        jwt_key: policy.jwt_key,
        send_login_emails: policy.send_login_emails,
    });
    Ok(Router::new().route(PATH, post(login)).with_state(state))
}

async fn login(State(state): State<Arc<BrowserJwt>>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let mut hosts = parts.headers.get_all(header::HOST).iter();
    if hosts.next() != Some(&state.host)
        || hosts.next().is_some()
        || parts.uri.query().is_some()
        || parts.headers.contains_key(header::AUTHORIZATION)
        || parts.headers.contains_key(header::COOKIE)
        || parts.headers.get_all(header::CONTENT_TYPE).iter().count() != 1
        || parts
            .headers
            .get(header::CONTENT_TYPE)
            .is_none_or(|value| value != "application/x-www-form-urlencoded")
    {
        return fallback();
    }
    let Ok(body) = to_bytes(body, 8192).await else {
        return fallback();
    };
    let Ok(form) = Form::from_urlencoded(None, &body) else {
        return fallback();
    };
    if !form.ignored_parameters(&["token"]).is_empty() {
        return fallback();
    }
    let Some(token) = form.post_value("token") else {
        return fallback();
    };
    let Claims::Authenticated(email) =
        api_jwt_token::authenticate(token, state.jwt_key.as_bytes(), SystemTime::now())
    else {
        return fallback();
    };
    let Ok(mut writer) = state.database.writer().await else {
        return unavailable();
    };
    let Ok(tx) = writer.transaction().await else {
        return unavailable();
    };
    let account = tx
        .query_opt(
            "SELECT u.id,u.email,u.delivery_email,u.api_key,u.password,u.enable_login_emails
         FROM zulip.zerver_userprofile u JOIN zulip.zerver_realm r ON r.id = u.realm_id
         WHERE r.id = $1 AND r.string_id = $2 AND NOT r.deactivated AND r.default_language = 'en'
           AND u.is_active AND NOT u.is_bot AND NOT u.is_mirror_dummy
           AND upper(u.delivery_email::text) = upper($3)
         FOR NO KEY UPDATE OF u FOR SHARE OF r",
            &[&state.realm_id, &state.realm_subdomain, &email],
        )
        .await;
    let account = match account {
        Ok(Some(account)) => account,
        Ok(None) => return fallback(),
        Err(_) => return unavailable(),
    };
    let (Ok(id), Ok(email), Ok(delivery), Ok(key), Ok(password), Ok(login_emails)) = (
        account.try_get::<_, i32>("id"),
        account.try_get::<_, &str>("email"),
        account.try_get::<_, &str>("delivery_email"),
        account.try_get::<_, &str>("api_key"),
        account.try_get::<_, &str>("password"),
        account.try_get::<_, bool>("enable_login_emails"),
    ) else {
        return unavailable();
    };
    if state.send_login_emails && login_emails {
        return fallback();
    }
    let cache = UserCache::from_keys(UserCache::profile_keys(
        id,
        state.realm_id,
        email,
        delivery,
        key,
    ));
    if tx
        .execute(
            "UPDATE zulip.zerver_userprofile SET last_login = clock_timestamp() WHERE id = $1",
            &[&id],
        )
        .await
        .is_err()
        || state.cache.invalidate(&cache).await.is_err()
    {
        return unavailable();
    }
    let Ok(Some(session)) = state
        .sessions
        .new_authenticated_session(
            &tx,
            id,
            password,
            BACKEND,
            state.session_age,
            state.session_cache.as_ref(),
        )
        .await
    else {
        return unavailable();
    };
    let client = client_name(None, None, &parts.headers);
    let client = if client.starts_with("Zulip") {
        client.as_str()
    } else {
        "website"
    };
    let Ok(db) = state.database.client().await else {
        return unavailable();
    };
    if state
        .activity
        .record(&db, id, "remote_user_jwt", client)
        .await
        .is_err()
    {
        return unavailable();
    }

    if tx.commit().await.is_err() || state.cache.invalidate(&cache).await.is_err() {
        return unavailable();
    }

    let mut response = (
        StatusCode::FOUND,
        [
            (header::LOCATION, state.origin.as_str()),
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (
                header::CONTENT_LANGUAGE,
                Locales::for_request(&parts.headers),
            ),
            (header::VARY, "Cookie, Accept-Language"),
        ],
    )
        .into_response();
    for cookie in session.cache_after_commit().await.into_iter().rev() {
        response.headers_mut().append(header::SET_COOKIE, cookie);
    }
    response
}

fn fallback() -> Response {
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", "@zulip_django_browser_jwt")],
    )
        .into_response()
}

fn unavailable() -> Response {
    StatusCode::SERVICE_UNAVAILABLE.into_response()
}
