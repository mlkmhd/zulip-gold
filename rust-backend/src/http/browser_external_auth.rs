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
    http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::json;

use crate::api_jwt_token::{self, Claims};

use super::{
    ActivityConfig, SessionConfig,
    activity::{ActivityPublisher, client_name},
    api_key_write::CacheManifest,
    browser_handoff::{HandoffClaim, HandoffStore},
    database::Database,
    form::Form,
    locale::Locales,
    scim_reads::user_email::EmailUpdate,
    session::{SessionCache, Sessions},
    user_settings_write::UserCache,
    video_call_create::origin,
};

mod external_identity;
mod github_provider;
mod gitlab_provider;
mod oauth_https;
mod oidc;
mod oidc_provider;
pub(super) mod oidc_signup;
mod saml;

pub use saml::{
    login_path as native_saml_login_path, router as native_saml_router,
    signup_policy as native_saml_signup_policy,
};

pub use oidc::{
    GITHUB_LOGIN, GITLAB_LOGIN, GOOGLE_LOGIN, github_router as native_github_router,
    gitlab_router as native_gitlab_router, google_router as native_google_router,
    login_path as native_oidc_login_path, router as native_oidc_router,
    signup_policy as native_oidc_signup_policy,
    social_signup_policy as native_social_signup_policy,
};

pub use oidc_signup::Policy as OidcSignupPolicy;

const JWT_PATH: &str = "/accounts/login/jwt/";
const HANDOFF_PATH: &str = "/accounts/login/subdomain/{token}";
const HANDOFF_PREFIX: &str = "/accounts/login/subdomain/";
const JWT_FALLBACK: &str = "@zulip_django_browser_jwt";
const HANDOFF_FALLBACK: &str = "@zulip_django_browser_handoff";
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
    jwt_key: Option<String>,
    #[serde(default)]
    handoff: bool,
    send_login_emails: bool,
}

struct ExternalSignIn {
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
    send_login_emails: bool,
    native: bool,
}

struct JwtSignIn {
    sign_in: ExternalSignIn,
    key: String,
}

struct HandoffSignIn {
    sign_in: ExternalSignIn,
    pending: HandoffStore,
}

enum Credential<'a> {
    Jwt(&'a str),
    Handoff(HandoffClaim),
    Oidc(&'a str, Option<external_identity::Bound<'a>>),
    Github(&'a str),
    Gitlab(&'a str),
    Google(&'a str),
    Saml(&'a str, Option<external_identity::Bound<'a>>),
}

pub async fn jwt_router(
    database: &str,
    session: SessionConfig<'_>,
    activity: ActivityConfig<'_>,
    policy: &Path,
) -> Result<Router, Box<dyn Error>> {
    jwt_router_with_browser(database, session, activity, policy, None).await
}

pub async fn native_jwt_router(
    database: &str,
    session: SessionConfig<'_>,
    activity: ActivityConfig<'_>,
    policy: &Path,
    origin: &str,
    realm_subdomain: &str,
) -> Result<Router, Box<dyn Error>> {
    jwt_router_with_browser(
        database,
        session,
        activity,
        policy,
        Some((origin, realm_subdomain)),
    )
    .await
}

pub fn native_api_jwt_policy(path: &Path) -> std::io::Result<super::api_jwt::Policy> {
    let policy: Policy = serde_json::from_slice(&fs::read(path)?)?;
    let Some(key) = policy
        .jwt_key
        .filter(|key| !key.is_empty() && !policy.handoff)
    else {
        return Err(std::io::Error::other(
            "Native JWT API-key exchange requires a browser JWT policy",
        ));
    };
    Ok(super::api_jwt::Policy::native(
        policy.realm_subdomain,
        policy.realm_id,
        key,
        policy.send_login_emails,
    ))
}

async fn jwt_router_with_browser(
    database: &str,
    session: SessionConfig<'_>,
    activity: ActivityConfig<'_>,
    policy: &Path,
    native_browser: Option<(&str, &str)>,
) -> Result<Router, Box<dyn Error>> {
    let mut policy: Policy = serde_json::from_slice(&fs::read(policy)?)?;
    let Some(key) = policy.jwt_key.take().filter(|key| !key.is_empty()) else {
        return Err("Browser JWT sign-in requires a realm signing key".into());
    };
    if policy.handoff {
        return Err("Browser JWT and handoff policies are separate".into());
    }
    let sign_in = configure(database, session, activity, policy, native_browser, false).await?;
    Ok(Router::new()
        .route(JWT_PATH, post(jwt))
        .with_state(Arc::new(JwtSignIn { sign_in, key })))
}

pub async fn handoff_router(
    database: &str,
    session: SessionConfig<'_>,
    activity: ActivityConfig<'_>,
    redis_url: &str,
    policy: &Path,
    native_browser: Option<(&str, &str)>,
) -> Result<Router, Box<dyn Error>> {
    let policy: Policy = serde_json::from_slice(&fs::read(policy)?)?;
    if !policy.handoff || policy.jwt_key.is_some() {
        return Err("Browser handoff requires its own sign-in policy".into());
    }
    let sign_in = configure(database, session, activity, policy, native_browser, false).await?;
    let pending = HandoffStore::connect(redis_url).await?;
    Ok(Router::new()
        .route(HANDOFF_PATH, get(handoff))
        .with_state(Arc::new(HandoffSignIn { sign_in, pending })))
}

async fn configure(
    database: &str,
    session: SessionConfig<'_>,
    activity: ActivityConfig<'_>,
    policy: Policy,
    native_browser: Option<(&str, &str)>,
    publishes_profile_updates: bool,
) -> Result<ExternalSignIn, Box<dyn Error>> {
    let Some(host) = policy.origin.strip_prefix("https://") else {
        return Err("External browser login requires a canonical HTTPS organization origin".into());
    };
    if origin(&policy.origin).as_deref() != Some(&policy.origin)
        || policy.realm_id <= 0
        || native_browser.map_or(policy.realm_subdomain.is_empty(), |(origin, subdomain)| {
            policy.origin != origin || policy.realm_subdomain != subdomain
        })
        || policy.session_age == 0
        || policy.session_cookie_name != session.cookie_name
        || policy.csrf_cookie_name != session.csrf_cookie_name
    {
        return Err("Invalid external browser login policy".into());
    }
    let sessions = Sessions::new(session)?;
    if !sessions.allows_backend(BACKEND) {
        return Err("External browser login requires the standard Zulip dummy backend".into());
    }
    if let Some(cache) = &policy.session_cache {
        cache.validate()?;
    }
    Ok(ExternalSignIn {
        database: Database::connect(database, false).await?,
        sessions,
        cache: CacheManifest::load(&policy.cache_manifest)?,
        session_cache: policy.session_cache,
        activity: ActivityPublisher::connect(
            activity,
            publishes_profile_updates,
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
        send_login_emails: policy.send_login_emails,
        native: native_browser.is_some(),
    })
}

fn ordinary_request(sign_in: &ExternalSignIn, uri: &Uri, headers: &HeaderMap) -> bool {
    let mut hosts = headers.get_all(header::HOST).iter();
    hosts.next() == Some(&sign_in.host)
        && hosts.next().is_none()
        && uri.query().is_none()
        && !headers.contains_key(header::AUTHORIZATION)
        && !headers.contains_key(header::COOKIE)
}

async fn jwt(State(state): State<Arc<JwtSignIn>>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    if !ordinary_request(&state.sign_in, &parts.uri, &parts.headers)
        || parts.headers.get_all(header::CONTENT_TYPE).iter().count() != 1
        || parts
            .headers
            .get(header::CONTENT_TYPE)
            .is_none_or(|value| value != "application/x-www-form-urlencoded")
    {
        return jwt_error(&state.sign_in, "Bad JSON web token");
    }
    let Ok(body) = to_bytes(body, 8192).await else {
        return jwt_error(&state.sign_in, "Bad JSON web token");
    };
    let Ok(form) = Form::from_urlencoded(None, &body) else {
        return jwt_error(&state.sign_in, "Bad JSON web token");
    };
    if !form.ignored_parameters(&["token"]).is_empty() {
        return jwt_error(&state.sign_in, "Bad JSON web token");
    }
    let Some(token) = form.post_value("token").filter(|token| !token.is_empty()) else {
        return jwt_error(&state.sign_in, "No JSON web token passed in request");
    };
    let email = match api_jwt_token::authenticate(token, state.key.as_bytes(), SystemTime::now()) {
        Claims::Authenticated(email) => email,
        Claims::MissingEmail => {
            return jwt_error(
                &state.sign_in,
                "No email specified in JSON web token claims",
            );
        }
        Claims::Invalid | Claims::Delegate => {
            return jwt_error(&state.sign_in, "Bad JSON web token");
        }
    };
    complete(
        &state.sign_in,
        &parts.headers,
        &state.sign_in.origin,
        Credential::Jwt(&email),
    )
    .await
}

async fn handoff(State(state): State<Arc<HandoffSignIn>>, request: Request) -> Response {
    let (parts, _) = request.into_parts();
    let invalid = || handoff_error(&state.sign_in);
    if parts.method != Method::GET
        || !ordinary_request(&state.sign_in, &parts.uri, &parts.headers)
        || parts.headers.contains_key(header::TRANSFER_ENCODING)
        || parts
            .headers
            .get(header::CONTENT_LENGTH)
            .is_some_and(|value| value != "0")
    {
        return invalid();
    }
    let Some(token) = parts.uri.path().strip_prefix(HANDOFF_PREFIX) else {
        return invalid();
    };
    let claim = match state
        .pending
        .peek(token, &state.sign_in.realm_subdomain)
        .await
    {
        Ok(Some(claim)) => claim,
        Ok(None) => return invalid(),
        Err(_) => return unavailable(),
    };
    let Some(location) = handoff_location(&state.sign_in.origin, &claim.redirect_to) else {
        return invalid();
    };
    complete(
        &state.sign_in,
        &parts.headers,
        &location,
        Credential::Handoff(claim),
    )
    .await
}

pub(in crate::http) fn handoff_location(origin: &str, path: &str) -> Option<String> {
    if path.is_empty() {
        return Some(origin.to_owned());
    }
    let without_suffix = path.split(['?', '#']).next()?;
    if !path.starts_with('/')
        || path.starts_with("//")
        || without_suffix
            .split('/')
            .any(|part| matches!(part, "." | ".."))
        || !path
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"/-_.~?&=#:".contains(&byte))
    {
        return None;
    }
    Some(format!("{origin}{path}"))
}

async fn complete(
    state: &ExternalSignIn,
    headers: &HeaderMap,
    location: &str,
    credential: Credential<'_>,
) -> Response {
    let (verified_email, query, fallback_location) = match &credential {
        Credential::Jwt(email) => (*email, "remote_user_jwt", JWT_FALLBACK),
        Credential::Oidc(email, _)
        | Credential::Github(email)
        | Credential::Gitlab(email)
        | Credential::Google(email)
        | Credential::Saml(email, _) => (*email, "log_into_subdomain", HANDOFF_FALLBACK),
        Credential::Handoff(claim) => {
            (claim.email.as_str(), "log_into_subdomain", HANDOFF_FALLBACK)
        }
    };
    let Ok(mut writer) = state.database.writer().await else {
        return unavailable();
    };
    let Ok(tx) = writer.transaction().await else {
        return unavailable();
    };
    let required_method = match &credential {
        Credential::Github(_) => Some("GitHub"),
        Credential::Gitlab(_) => Some("GitLab"),
        Credential::Google(_) => Some("Google"),
        Credential::Saml(..) => Some("SAML"),
        _ => None,
    };
    let bound = match &credential {
        Credential::Oidc(_, bound) | Credential::Saml(_, bound) => *bound,
        _ => None,
    };
    let account = if let Some(bound) = bound {
        bound
            .account(
                &tx,
                state.realm_id,
                &state.realm_subdomain,
                verified_email,
                required_method,
            )
            .await
    } else {
        tx.query_opt(
            "SELECT u.id,u.email,u.delivery_email,u.api_key,u.password,u.enable_login_emails
         FROM zulip.zerver_userprofile u JOIN zulip.zerver_realm r ON r.id = u.realm_id
         WHERE r.id = $1 AND r.string_id = $2 AND NOT r.deactivated AND r.default_language = 'en'
           AND u.is_active AND NOT u.is_bot AND NOT u.is_mirror_dummy
           AND upper(u.delivery_email::text) = upper($3)
           AND ($4::text IS NULL OR EXISTS (
               SELECT 1 FROM zulip.zerver_realmauthenticationmethod AS method
               WHERE method.realm_id = r.id AND method.name = $4
           ))
         FOR NO KEY UPDATE OF u FOR SHARE OF r",
            &[
                &state.realm_id,
                &state.realm_subdomain,
                &verified_email,
                &required_method,
            ],
        )
        .await
    };
    let account = match account {
        Ok(Some(account)) => account,
        Ok(None) if state.native => {
            let message = match credential {
                Credential::Jwt(_) => "An active account is required for JWT sign-in.",
                Credential::Handoff(_) => "An active account is required for browser sign-in.",
                Credential::Oidc(..) => "An active account is required for OpenID Connect sign-in.",
                Credential::Github(_) => "An active account is required for GitHub sign-in.",
                Credential::Gitlab(_) => "An active account is required for GitLab sign-in.",
                Credential::Google(_) => "An active account is required for Google sign-in.",
                Credential::Saml(..) => "An active account is required for SAML sign-in.",
            };
            return native_sign_in_error(StatusCode::FORBIDDEN, message);
        }
        Ok(None) => return fallback(fallback_location),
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
        return fallback(fallback_location);
    }
    let email_update = if let Some(bound) = bound {
        match bound
            .email_update(
                &tx,
                state.realm_id,
                id,
                verified_email,
                delivery,
                &state.cache,
            )
            .await
        {
            Ok(update) => update,
            Err(_) => return unavailable(),
        }
    } else {
        None
    };
    if let Credential::Handoff(claim) = credential {
        match claim.take().await {
            Ok(true) => {}
            Ok(false) => return handoff_error(state),
            Err(_) => return unavailable(),
        }
    }
    if let Some(EmailUpdate::Changed { keys, .. }) = &email_update
        && state.cache.invalidate(keys).await.is_err()
    {
        return unavailable();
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
    let client = client_name(None, None, headers);
    let client = if client.starts_with("Zulip") {
        client.as_str()
    } else {
        "website"
    };
    let Ok(db) = state.database.client().await else {
        return unavailable();
    };
    if state.activity.record(&db, id, query, client).await.is_err() {
        return unavailable();
    }

    if tx.commit().await.is_err() || state.cache.invalidate(&cache).await.is_err() {
        return unavailable();
    }
    if let Some(EmailUpdate::Changed { keys, events }) = email_update {
        if let Err(error) = state.cache.invalidate(&keys).await {
            eprintln!("Could not invalidate the OpenID Connect account cache: {error}");
        }
        for (recipients, event) in events {
            if let Err(error) = state
                .activity
                .notify_event(state.realm_id, &recipients, event)
                .await
            {
                eprintln!("Could not publish an OpenID Connect profile update: {error}");
            }
        }
    }

    let mut response = (
        StatusCode::FOUND,
        [
            (header::LOCATION, location),
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CONTENT_LANGUAGE, Locales::for_request(headers)),
            (header::VARY, "Cookie, Accept-Language"),
        ],
    )
        .into_response();
    if state.native {
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    for cookie in session.cache_after_commit().await.into_iter().rev() {
        response.headers_mut().append(header::SET_COOKIE, cookie);
    }
    response
}

fn fallback(location: &str) -> Response {
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", location)],
    )
        .into_response()
}

fn jwt_error(state: &ExternalSignIn, message: &'static str) -> Response {
    if state.native {
        return native_sign_in_error(StatusCode::BAD_REQUEST, message);
    }
    fallback(JWT_FALLBACK)
}

fn handoff_error(state: &ExternalSignIn) -> Response {
    if state.native {
        return native_sign_in_error(StatusCode::BAD_REQUEST, "Invalid browser sign-in token");
    }
    fallback(HANDOFF_FALLBACK)
}

fn native_sign_in_error(status: StatusCode, message: &'static str) -> Response {
    (
        status,
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        json!({"result": "error", "msg": message}).to_string(),
    )
        .into_response()
}

fn unavailable() -> Response {
    StatusCode::SERVICE_UNAVAILABLE.into_response()
}
