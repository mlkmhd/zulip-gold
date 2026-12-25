use std::{
    collections::HashSet,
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
    http::{HeaderValue, StatusCode, Uri, header},
    response::{IntoResponse, Response},
    routing::post,
};
use serde::Deserialize;

use super::{
    RateLimitConfig, SessionConfig,
    api_key_write::CacheManifest,
    csrf::WebPostScheme,
    database::Database,
    form::Form,
    locale::Locales,
    password_api_key,
    rate_limit::RateLimiter,
    session::{EMAIL_BACKEND, SessionCache, Sessions},
    user_reads::NEVER_CACHE,
    user_settings_write::UserCache,
    video_call_create::origin,
};

const LOGIN: &str = "/accounts/login/";
const SHORT_LOGIN: &str = "/login/";
const FIELDS: &[&str] = &["username", "password", "next", "csrfmiddlewaretoken"];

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
    #[serde(default)]
    languages: HashSet<String>,
    password: password_api_key::Config,
}

struct Login {
    database: Database,
    password: password_api_key::Policy,
    sessions: Sessions,
    limiter: RateLimiter,
    cache: CacheManifest,
    session_cache: Option<SessionCache>,
    host: HeaderValue,
    realm_id: i32,
    realm_subdomain: String,
    session_age: u32,
    languages: HashSet<String>,
}

pub async fn router(
    database: &str,
    session: SessionConfig<'_>,
    rate_limit: RateLimitConfig<'_>,
    policy: &Path,
) -> Result<Router, Box<dyn Error>> {
    let policy: Policy = serde_json::from_slice(&fs::read(policy)?)?;
    let Some(host) = policy.origin.strip_prefix("https://") else {
        return Err("Browser login requires a canonical HTTPS organization origin".into());
    };
    if origin(&policy.origin).as_deref() != Some(&policy.origin)
        || policy.realm_id <= 0
        || policy.realm_subdomain.is_empty()
        || policy.session_age == 0
        || policy.session_cookie_name != session.cookie_name
        || policy.csrf_cookie_name != session.csrf_cookie_name
        || policy
            .languages
            .iter()
            .any(|code| Locales::supported_language(code) != Some(code.as_str()))
    {
        return Err("Invalid browser login policy".into());
    }
    let sessions = Sessions::new(session)?;
    let password = password_api_key::Policy::from_config(policy.password)?;
    if !password.enabled() || !sessions.allows_backend(EMAIL_BACKEND) {
        return Err("Browser login requires the standard email and password policy".into());
    }
    if let Some(cache) = &policy.session_cache {
        cache.validate()?;
    }
    let state = Arc::new(Login {
        database: Database::connect(database, false).await?,
        password,
        sessions,
        limiter: RateLimiter::connect(rate_limit).await?,
        cache: CacheManifest::load(&policy.cache_manifest)?,
        session_cache: policy.session_cache,
        host: host.parse()?,
        realm_id: policy.realm_id,
        realm_subdomain: policy.realm_subdomain,
        session_age: policy.session_age,
        languages: policy.languages,
    });
    let router = Router::new()
        .route(LOGIN, post(login))
        .route(SHORT_LOGIN, post(login));
    let router = if state.languages.is_empty() {
        router
    } else {
        router
            .route("/{language}/accounts/login/", post(login))
            .route("/{language}/login/", post(login))
    };
    Ok(router.with_state(state))
}

async fn login(State(state): State<Arc<Login>>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let (language, vary) = if matches!(parts.uri.path(), LOGIN | SHORT_LOGIN) {
        (
            Locales::for_request(&parts.headers),
            "Cookie, Accept-Language",
        )
    } else {
        let Some((code, _)) = parts
            .uri
            .path()
            .strip_prefix('/')
            .and_then(|path| path.split_once('/'))
        else {
            return fallback();
        };
        if !state.languages.contains(code) {
            return fallback();
        }
        (code, "Cookie")
    };
    let mut hosts = parts.headers.get_all(header::HOST).iter();
    if hosts.next() != Some(&state.host)
        || hosts.next().is_some()
        || parts.uri.query().is_some()
        || parts.headers.contains_key(header::AUTHORIZATION)
        || !state.sessions.has_only_csrf_cookie(&parts.headers)
        || parts.headers.get_all(header::ORIGIN).iter().count() > 1
        || parts.headers.get_all(header::REFERER).iter().count() > 1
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
    if !form.ignored_parameters(FIELDS).is_empty()
        || WebPostScheme::Https
            .validate(
                &parts.headers,
                state.sessions.csrf_cookie(&parts.headers),
                form.post_value("csrfmiddlewaretoken"),
            )
            .is_err()
    {
        return fallback();
    }
    let Some((username, password)) = password_api_key::credentials(&form) else {
        return fallback();
    };
    let Some(location) = destination(form.post_value("next")) else {
        return fallback();
    };
    let Ok(database) = state.database.client().await else {
        return fallback();
    };
    let Ok(Some(account)) = state
        .password
        .account(&database, &state.realm_subdomain, username)
        .await
    else {
        return fallback();
    };
    let rules = state.password.rules();
    if !state
        .limiter
        .peek_password_authentication(username, rules)
        .await
        .is_ok_and(|limit| limit.retry_after.is_none())
    {
        return fallback();
    }
    let Some(slot) = state.password.verification_slot() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let candidate = password.to_owned();
    let hash = account.password_hash.clone();
    if !matches!(
        tokio::task::spawn_blocking(move || {
            let _slot = slot;
            password_api_key::verify(&candidate, &hash)
        })
        .await,
        Ok(true)
    ) {
        return fallback();
    }
    let unavailable = || StatusCode::SERVICE_UNAVAILABLE.into_response();
    let Ok(mut writer) = state.database.writer().await else {
        return unavailable();
    };
    let Ok(tx) = writer.transaction().await else {
        return unavailable();
    };
    let django_hash = format!("argon2{}", account.password_hash);
    let row = tx
        .query_opt(
            "SELECT u.email, u.delivery_email, u.api_key, u.enable_login_emails
         FROM zulip.zerver_userprofile u JOIN zulip.zerver_realm r ON r.id = u.realm_id
         WHERE u.id = $1 AND r.id = $2 AND r.string_id = $3 AND u.password = $4
           AND NOT r.deactivated AND r.default_language = 'en'
           AND u.is_active AND NOT u.is_bot AND NOT u.is_mirror_dummy
           AND upper(u.delivery_email::text) = upper($5)
           AND EXISTS (
             SELECT 1 FROM zulip.zerver_realmauthenticationmethod m
             WHERE m.realm_id = r.id AND m.name = 'Email'
           )
         FOR NO KEY UPDATE OF u FOR SHARE OF r",
            &[
                &account.id,
                &state.realm_id,
                &state.realm_subdomain,
                &django_hash,
                &username,
            ],
        )
        .await;
    let row = match row {
        Ok(Some(row)) => row,
        Ok(None) => return fallback(),
        Err(_) => return unavailable(),
    };
    let (Ok(email), Ok(delivery), Ok(key), Ok(email_enabled)) = (
        row.try_get::<_, &str>("email"),
        row.try_get::<_, &str>("delivery_email"),
        row.try_get::<_, &str>("api_key"),
        row.try_get::<_, bool>("enable_login_emails"),
    ) else {
        return unavailable();
    };
    if state.password.sends_login_emails() && email_enabled {
        return fallback();
    }
    let limit = match state
        .limiter
        .check_password_authentication(username, rules)
        .await
    {
        Ok(limit) if limit.retry_after.is_none() => limit,
        Ok(_) => return fallback(),
        Err(_) => return unavailable(),
    };
    if state
        .limiter
        .clear_password_authentication(username)
        .await
        .is_err()
    {
        return unavailable();
    }
    let cache = UserCache::from_keys(UserCache::profile_keys(
        account.id,
        state.realm_id,
        email,
        delivery,
        key,
    ));
    if tx
        .execute(
            "UPDATE zulip.zerver_userprofile SET last_login = clock_timestamp() WHERE id = $1",
            &[&account.id],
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
            account.id,
            &django_hash,
            EMAIL_BACKEND,
            state.session_age,
            state.session_cache.as_ref(),
        )
        .await
    else {
        return unavailable();
    };
    if tx.commit().await.is_err() || state.cache.invalidate(&cache).await.is_err() {
        return unavailable();
    }
    let cookies = session.cache_after_commit().await;
    eprintln!(
        "Browser email login realm={} user_id={}",
        state.realm_id, account.id
    );
    let expires = httpdate::fmt_http_date(SystemTime::now());
    let mut response = (
        StatusCode::FOUND,
        [
            (header::LOCATION, location),
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CONTENT_LANGUAGE, language),
            (header::CACHE_CONTROL, NEVER_CACHE),
            (header::EXPIRES, &expires),
            (header::VARY, vary),
        ],
    )
        .into_response();
    for cookie in cookies.into_iter().rev() {
        response.headers_mut().append(header::SET_COOKIE, cookie);
    }
    limit.set_headers(response.headers_mut());
    response
}

fn destination(value: Option<&str>) -> Option<&str> {
    let next = value.filter(|value| !value.is_empty()).unwrap_or("/");
    let uri: Uri = next.parse().ok()?;
    if !next.starts_with('/')
        || next.starts_with("//")
        || !next
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"/-_.~?&=#:".contains(&byte))
        || uri.scheme().is_some()
        || uri.authority().is_some()
    {
        return None;
    }
    Some(next)
}

fn fallback() -> Response {
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", "@zulip_django_browser_login")],
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::destination;

    #[test]
    fn login_redirect_accepts_supported_local_destinations() {
        assert_eq!(destination(None), Some("/"));
        assert_eq!(
            destination(Some("/settings?tab=profile")),
            Some("/settings?tab=profile")
        );
        assert_eq!(destination(Some("https://example.com/")), None);
        assert_eq!(destination(Some("settings")), None);
    }
}
