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
    http::{HeaderMap, HeaderValue, StatusCode, Uri, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::{Deserialize, Serialize};

use super::{
    ActivityConfig, RateLimitConfig, SessionConfig,
    activity::ActivityPublisher,
    api_key_write::CacheManifest,
    browser_ldap::{self, Directory},
    csrf::{self, WebPostScheme},
    database::Database,
    form::Form,
    local_storage::LocalStorage,
    locale::Locales,
    password_api_key,
    rate_limit::RateLimiter,
    session::{EMAIL_BACKEND, LogoutMode, SessionCache, SessionLookup, Sessions},
    user_directory::{DirectRecipient, search_direct_recipients},
    user_reads::{NEVER_CACHE, native_signup::public_signup_available},
    user_settings_write::UserCache,
    video_call_create::origin,
};

mod authenticator_enrollment;
mod messaging_page;
mod native_password_recovery;
mod native_server_settings;
mod native_uploads;
mod native_web;
mod second_factor;
pub(super) use native_web::available_languages;

#[derive(Clone, Copy)]
pub struct NativeMessaging {
    pub edits: bool,
    pub deletes: bool,
}

pub struct NativeAssets<'a> {
    pub realm_subdomain: &'a str,
    pub serve_server_settings: bool,
    pub web_package: Option<&'a Path>,
    pub embedded_bots: bool,
    pub attachment_directory: Option<&'a Path>,
    pub thumbnail_renderer: Option<super::thumbnail_worker::OnDemand>,
    pub recovery_activity: Option<ActivityConfig<'a>>,
    pub logout_events: Option<(ActivityConfig<'a>, &'a Path)>,
    pub verify_two_factor: bool,
    pub public_signup: bool,
    pub signup_disposable_domains: bool,
    pub signup_generated_avatars: bool,
    pub signup_welcome_delivery: bool,
    pub oidc_login: Option<String>,
    pub saml_login: Option<String>,
    pub ldap_policy: Option<&'a Path>,
    pub ldap_email_profile: Option<&'a Path>,
    pub github_login: bool,
    pub gitlab_login: bool,
    pub google_login: bool,
}

const LOGIN: &str = "/accounts/login/";
const SHORT_LOGIN: &str = "/login/";
const LOGOUT: &str = "/accounts/logout/";
pub(super) const DEFAULT_SESSION_AGE: u32 = 14 * 24 * 60 * 60;
const FIELDS: &[&str] = &[
    "username",
    "password",
    "next",
    "csrfmiddlewaretoken",
    "otp_token",
];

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
    ldap: Option<Directory>,
    ldap_email_profile: Option<super::own_profile::ProfileReadRehearsal>,
    sessions: Sessions,
    limiter: RateLimiter,
    cache: Option<CacheManifest>,
    session_cache: Option<SessionCache>,
    host: HeaderValue,
    realm_id: i32,
    realm_subdomain: String,
    session_age: u32,
    languages: HashSet<String>,
    native_messaging: Option<NativeMessaging>,
    native_web: Option<native_web::Home>,
    native_version: Option<native_server_settings::Version>,
    native_password_recovery: Option<native_password_recovery::Recovery>,
    logout_signals: Option<LogoutSignals>,
    verify_two_factor: bool,
    public_signup: bool,
    signup_disposable_domains: bool,
    signup_generated_avatars: bool,
    signup_welcome_delivery: bool,
    oidc_login: Option<String>,
    saml_login: Option<String>,
    github_login: bool,
    gitlab_login: bool,
    google_login: bool,
    native_uploads: Option<Arc<LocalStorage>>,
    thumbnail_renderer: Option<super::thumbnail_worker::OnDemand>,
}

struct LogoutSignals {
    activity: ActivityPublisher,
    cache: CacheManifest,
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
        ldap: None,
        ldap_email_profile: None,
        sessions,
        limiter: RateLimiter::connect(rate_limit).await?,
        cache: Some(CacheManifest::load(&policy.cache_manifest)?),
        session_cache: policy.session_cache,
        host: host.parse()?,
        realm_id: policy.realm_id,
        realm_subdomain: policy.realm_subdomain,
        session_age: policy.session_age,
        languages: policy.languages,
        native_messaging: None,
        native_web: None,
        native_version: None,
        native_password_recovery: None,
        logout_signals: None,
        verify_two_factor: false,
        public_signup: false,
        signup_disposable_domains: false,
        signup_generated_avatars: false,
        signup_welcome_delivery: false,
        oidc_login: None,
        saml_login: None,
        github_login: false,
        gitlab_login: false,
        google_login: false,
        native_uploads: None,
        thumbnail_renderer: None,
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

pub async fn native_router(
    database: &str,
    session: SessionConfig<'_>,
    rate_limit: RateLimitConfig<'_>,
    canonical_origin: &str,
    password_policy: &Path,
    native_messaging: Option<NativeMessaging>,
    assets: NativeAssets<'_>,
) -> Result<Router, Box<dyn Error>> {
    let Some(host) = canonical_origin.strip_prefix("https://") else {
        return Err("Native browser login requires a canonical HTTPS origin".into());
    };
    if origin(canonical_origin).as_deref() != Some(canonical_origin)
        || !session.cookie_name.starts_with("__Host-")
        || !session.csrf_cookie_name.starts_with("__Host-")
    {
        return Err(
            "Native browser login requires a canonical HTTPS origin and __Host- cookies".into(),
        );
    }
    let sessions = Sessions::new(session)?;
    let password = password_api_key::Policy::from_file(password_policy)?;
    if !password.enabled() || !password.standalone() || !sessions.allows_backend(EMAIL_BACKEND) {
        return Err(
            "Native browser login requires the standalone email and password policy".into(),
        );
    }
    let realm = assets.realm_subdomain;
    let ldap = assets
        .ldap_policy
        .map(|path| Directory::load(path, realm))
        .transpose()?;
    if ldap.is_some() && !sessions.allows_backend(browser_ldap::BACKEND) {
        return Err(
            "Configure the LDAP session backend before enabling native LDAP sign-in".into(),
        );
    }
    let (canonical_origin, host) = if realm.is_empty() {
        (canonical_origin.to_owned(), host.to_owned())
    } else {
        if !valid_realm_dns_label(realm) {
            return Err("Select a valid native browser organization".into());
        }
        let host = format!("{realm}.{host}");
        let candidate = format!("https://{host}");
        if origin(&candidate).as_deref() != Some(&candidate) {
            return Err("Invalid HTTPS origin for the native browser organization".into());
        }
        (candidate, host)
    };
    let native_password_recovery = if let Some(activity) = assets.recovery_activity {
        Some(native_password_recovery::Recovery {
            origin: canonical_origin,
            mail: ActivityPublisher::connect(
                activity,
                false,
                false,
                false,
                None,
                None,
                (false, false),
            )
            .await?,
            password_slots: Arc::new(tokio::sync::Semaphore::new(2)),
        })
    } else {
        None
    };
    let ldap_email_profile = assets
        .ldap_email_profile
        .filter(|_| {
            assets.logout_events.is_some()
                && ldap.as_ref().is_some_and(Directory::maps_linked_identity)
        })
        .map(super::own_profile::ProfileReadRehearsal::from_pilot_directory)
        .transpose()?;
    let logout_signals = if let Some((activity, cache)) = assets.logout_events {
        Some(LogoutSignals {
            activity: ActivityPublisher::connect(
                activity,
                ldap_email_profile.is_some(),
                false,
                false,
                None,
                None,
                (false, false),
            )
            .await?,
            cache: CacheManifest::load(cache)?,
        })
    } else {
        None
    };
    let native_web = assets
        .web_package
        .map(|package| {
            native_web::Home::load(package, assets.embedded_bots, assets.verify_two_factor)
        })
        .transpose()?;
    let native_uploads = assets
        .attachment_directory
        .map(LocalStorage::open)
        .transpose()?
        .map(Arc::new);
    let database = Database::connect(database, false).await?;
    let realm_id = database
        .client()
        .await?
        .query_opt(
            "SELECT id FROM zulip.zerver_realm WHERE string_id = $1 AND NOT deactivated",
            &[&realm],
        )
        .await?
        .ok_or("Native browser login requires the selected organization to be active")?
        .try_get("id")?;
    let router = Router::new()
        .route("/", get(native_home))
        .route(LOGIN, get(native_login_page).post(login))
        .route(SHORT_LOGIN, get(native_login_page).post(login))
        .route(LOGOUT, post(native_logout));
    let (router, native_version) = if assets.serve_server_settings {
        let version = native_server_settings::Version::from_source()
            .ok_or("Could not load the native server version")?;
        (
            router.route(
                native_server_settings::PATH,
                get(native_server_settings::serve),
            ),
            Some(version),
        )
    } else {
        (router, None)
    };
    let router = if native_messaging.is_some() {
        router
            .route(messaging_page::PATH, get(native_messages))
            .route("/json/direct-message-recipients", get(native_recipients))
            .route("/native-messages.css", get(messaging_page::stylesheet))
            .route("/native-messages.js", get(messaging_page::script))
    } else {
        router
    };
    let router = if assets.verify_two_factor {
        authenticator_enrollment::routes(router)
    } else {
        router
    };
    let router = if native_uploads.is_some() {
        native_uploads::routes(router)
    } else {
        router
    };
    let router = if native_password_recovery.is_some() {
        native_password_recovery::routes(router)
    } else {
        router
    };
    Ok(router.with_state(Arc::new(Login {
        database,
        password,
        ldap,
        ldap_email_profile,
        sessions,
        limiter: RateLimiter::connect(rate_limit).await?,
        cache: None,
        session_cache: None,
        host: host.parse()?,
        realm_id,
        realm_subdomain: realm.to_owned(),
        session_age: DEFAULT_SESSION_AGE,
        languages: HashSet::new(),
        native_messaging,
        native_web,
        native_version,
        native_password_recovery,
        logout_signals,
        verify_two_factor: assets.verify_two_factor,
        public_signup: assets.public_signup,
        signup_disposable_domains: assets.signup_disposable_domains,
        signup_generated_avatars: assets.signup_generated_avatars,
        signup_welcome_delivery: assets.signup_welcome_delivery,
        oidc_login: assets.oidc_login,
        saml_login: assets.saml_login,
        github_login: assets.github_login,
        gitlab_login: assets.gitlab_login,
        google_login: assets.google_login,
        native_uploads,
        thumbnail_renderer: assets.thumbnail_renderer,
    })))
}

fn valid_realm_dns_label(realm: &str) -> bool {
    !realm.is_empty()
        && realm.len() <= 63
        && !realm.starts_with('-')
        && !realm.ends_with('-')
        && realm
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

async fn login(State(state): State<Arc<Login>>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let standalone = state.cache.is_none();
    let signup = signup_available(&state, &parts.headers).await;
    let reject = |status| {
        if standalone {
            if native_host(&state, &parts.headers) {
                native_login_form(&state, &parts.headers, status, signup)
            } else {
                StatusCode::BAD_REQUEST.into_response()
            }
        } else {
            fallback()
        }
    };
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
        || if standalone {
            state.sessions.has_session_cookie(&parts.headers)
        } else {
            !state.sessions.has_only_csrf_cookie(&parts.headers)
        }
        || parts.headers.get_all(header::COOKIE).iter().count() > 1
        || parts.headers.get_all(header::ORIGIN).iter().count() > 1
        || parts.headers.get_all(header::REFERER).iter().count() > 1
        || parts
            .headers
            .get(header::CONTENT_TYPE)
            .is_none_or(|value| value != "application/x-www-form-urlencoded")
    {
        return reject(StatusCode::BAD_REQUEST);
    }
    let Ok(body) = to_bytes(body, 8192).await else {
        return reject(StatusCode::BAD_REQUEST);
    };
    let Ok(form) = Form::from_urlencoded(None, &body) else {
        return reject(StatusCode::BAD_REQUEST);
    };
    if !form.ignored_parameters(FIELDS).is_empty()
        || (!state.verify_two_factor && form.post_value("otp_token").is_some())
    {
        return reject(StatusCode::BAD_REQUEST);
    }
    let csrf_cookie = if standalone {
        state.sessions.unique_csrf_cookie(&parts.headers)
    } else {
        state.sessions.csrf_cookie(&parts.headers)
    };
    if WebPostScheme::Https
        .validate(
            &parts.headers,
            csrf_cookie,
            form.post_value("csrfmiddlewaretoken"),
        )
        .is_err()
    {
        return reject(StatusCode::FORBIDDEN);
    }
    let allows_usernames =
        standalone && state.ldap.as_ref().is_some_and(Directory::allows_usernames);
    let Some((username, password)) = password_api_key::credentials(&form, allows_usernames) else {
        return reject(StatusCode::BAD_REQUEST);
    };
    let Some(location) = destination(form.post_value("next")) else {
        return reject(StatusCode::BAD_REQUEST);
    };
    let unavailable = || reject(StatusCode::SERVICE_UNAVAILABLE);
    let Ok(database) = state.database.client().await else {
        return unavailable();
    };
    let account = match state
        .password
        .account(&database, &state.realm_subdomain, username)
        .await
    {
        Ok(Some(account)) => Some(account),
        Ok(None) if standalone => None,
        _ => return unavailable(),
    };
    let rules = state.password.rules();
    let quota_username = if standalone {
        std::borrow::Cow::Owned(username.to_ascii_lowercase())
    } else {
        std::borrow::Cow::Borrowed(username)
    };
    let Some(slot) = state.password.verification_slot() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let native_limit = if standalone {
        let Ok(limit) = state
            .limiter
            .check_password_authentication(&quota_username, rules)
            .await
        else {
            return unavailable();
        };
        if let Some(retry) = limit.retry_after {
            let mut response = reject(StatusCode::TOO_MANY_REQUESTS);
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from(retry.ceil() as u64));
            limit.set_headers(response.headers_mut());
            return response;
        }
        Some(limit)
    } else if state
        .limiter
        .peek_password_authentication(username, rules)
        .await
        .is_ok_and(|limit| limit.retry_after.is_none())
    {
        None
    } else {
        return fallback();
    };
    let candidate = password.to_owned();
    let hash = account
        .as_ref()
        .map(|account| account.password_hash.as_str())
        .or_else(|| state.password.missing_account_hash())
        .expect("Missing accounts are only handled by the standalone policy")
        .to_owned();
    let valid = tokio::task::spawn_blocking(move || {
        let _slot = slot;
        password_api_key::verify(&candidate, &hash)
    })
    .await;
    let (account, auth_method, backend, directory_id) = match (valid, account) {
        (Ok(true), Some(account)) => (account, "Email", EMAIL_BACKEND, None),
        (Ok(_), _) if standalone => {
            let Some(directory) = &state.ldap else {
                return reject(StatusCode::UNAUTHORIZED);
            };
            let (mut account, identity) = match directory
                .authenticate_account(
                    &database,
                    Some(&state.database),
                    state.realm_id,
                    username,
                    password,
                )
                .await
            {
                Ok(Some(account)) => account,
                Ok(None) => return reject(StatusCode::UNAUTHORIZED),
                Err(_) => return unavailable(),
            };
            if let (Some(profile), Some(signals)) =
                (&state.ldap_email_profile, &state.logout_signals)
                && super::native_ldap_emails::synchronize_login(
                    &state.database,
                    state.realm_id,
                    &mut account,
                    &identity,
                    &signals.cache,
                    profile,
                    &signals.activity,
                )
                .await
                .is_err()
            {
                return unavailable();
            }
            (
                account,
                "LDAP",
                browser_ldap::BACKEND,
                identity.directory_id,
            )
        }
        (Ok(_), _) => return reject(StatusCode::UNAUTHORIZED),
        (Err(_), _) => return unavailable(),
    };
    let unavailable = || StatusCode::SERVICE_UNAVAILABLE.into_response();
    let Ok(mut writer) = state.database.writer().await else {
        return unavailable();
    };
    let Ok(tx) = writer.transaction().await else {
        return unavailable();
    };
    let realm_lock = if standalone { "" } else { " FOR SHARE OF r" };
    let row = tx
        .query_opt(
            &format!(
                "SELECT u.email, u.delivery_email, u.api_key, u.enable_login_emails
         FROM zulip.zerver_userprofile u JOIN zulip.zerver_realm r ON r.id = u.realm_id
         WHERE u.id = $1 AND r.id = $2 AND r.string_id = $3 AND u.password = $4
           AND NOT r.deactivated AND ($6 OR r.default_language = 'en')
           AND u.is_active AND NOT u.is_bot AND NOT u.is_mirror_dummy
           AND upper(u.delivery_email::text) = upper($5)
           AND EXISTS (
             SELECT 1 FROM zulip.zerver_realmauthenticationmethod m
             WHERE m.realm_id = r.id AND m.name = $7
           )
           AND ($7 = 'Email' OR CASE WHEN $8::text IS NULL THEN NOT EXISTS (
               SELECT FROM zulip.zerver_externalauthid external
               WHERE external.realm_id=r.id AND external.user_id=u.id AND external.external_auth_method_name='ldap'
           ) ELSE EXISTS (
               SELECT FROM zulip.zerver_externalauthid external
               WHERE external.realm_id=r.id AND external.user_id=u.id
                 AND external.external_auth_method_name='ldap' AND external.external_auth_id=$8
           ) END)
         FOR NO KEY UPDATE OF u{realm_lock}"
            ),
            &[
                &account.id,
                &state.realm_id,
                &state.realm_subdomain,
                &account.password_hash,
                &account.email,
                &standalone,
                &auth_method,
                &directory_id,
            ],
        )
        .await;
    let row = match row {
        Ok(Some(row)) => row,
        Ok(None) => return reject(StatusCode::UNAUTHORIZED),
        Err(_) => return unavailable(),
    };
    let device = if state.verify_two_factor {
        match second_factor::verify(&tx, account.id, form.post_value("otp_token")).await {
            Ok(second_factor::Verification::NotEnrolled) => None,
            Ok(second_factor::Verification::Verified(device)) => Some(device),
            Ok(second_factor::Verification::Required) => {
                return second_factor_form(&state, &parts.headers, StatusCode::OK, location);
            }
            Ok(second_factor::Verification::Invalid) => {
                if tx.commit().await.is_err() {
                    return unavailable();
                }
                return second_factor_form(
                    &state,
                    &parts.headers,
                    StatusCode::UNAUTHORIZED,
                    location,
                );
            }
            Ok(second_factor::Verification::Unavailable) => return unavailable(),
            Err(error) => {
                eprintln!("Could not verify a browser authentication device: {error}");
                return unavailable();
            }
        }
    } else {
        None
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
        return reject(StatusCode::UNAUTHORIZED);
    }
    let limit = if let Some(limit) = native_limit {
        limit
    } else {
        match state
            .limiter
            .check_password_authentication(username, rules)
            .await
        {
            Ok(limit) if limit.retry_after.is_none() => limit,
            Ok(_) => return fallback(),
            Err(_) => return unavailable(),
        }
    };
    if state
        .limiter
        .clear_password_authentication(&quota_username)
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
        || invalidate_cache(&state.cache, &cache).await.is_err()
    {
        return unavailable();
    }
    let session = match device {
        Some(device) => {
            state
                .sessions
                .new_verified_session(
                    &tx,
                    account.id,
                    &account.password_hash,
                    backend,
                    state.session_age,
                    &device,
                )
                .await
        }
        None => {
            state
                .sessions
                .new_authenticated_session(
                    &tx,
                    account.id,
                    &account.password_hash,
                    backend,
                    state.session_age,
                    state.session_cache.as_ref(),
                )
                .await
        }
    };
    let Ok(Some(session)) = session else {
        return unavailable();
    };
    if tx.commit().await.is_err() || invalidate_cache(&state.cache, &cache).await.is_err() {
        return unavailable();
    }
    let cookies = session.cache_after_commit().await;
    eprintln!(
        "Browser {auth_method} login realm={} user_id={}",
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

async fn invalidate_cache(cache: &Option<CacheManifest>, keys: &UserCache) -> std::io::Result<()> {
    if let Some(cache) = cache {
        cache.invalidate(keys).await?;
    }
    Ok(())
}

fn native_host(state: &Login, headers: &HeaderMap) -> bool {
    let mut hosts = headers.get_all(header::HOST).iter();
    hosts.next() == Some(&state.host) && hosts.next().is_none()
}

async fn native_session(state: &Login, headers: &HeaderMap) -> Result<Option<i32>, StatusCode> {
    if !native_host(state, headers) {
        return Err(StatusCode::BAD_REQUEST);
    }
    state
        .sessions
        .lookup(&state.database, headers)
        .await
        .map(|session| match session {
            SessionLookup::User(user, _)
                if user.realm_id == state.realm_id
                    && user.active
                    && !user.realm_deactivated
                    && !user.is_bot =>
            {
                Some(user.id)
            }
            _ => None,
        })
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)
}

async fn signup_available(state: &Login, headers: &HeaderMap) -> bool {
    if !state.public_signup || !native_host(state, headers) {
        return false;
    }
    let providers: Vec<_> = [
        state.github_login.then_some("GitHub"),
        state.gitlab_login.then_some("GitLab"),
        state.google_login.then_some("Google"),
        state.saml_login.is_some().then_some("SAML"),
    ]
    .into_iter()
    .flatten()
    .collect();
    public_signup_available(
        &state.database,
        state.realm_id,
        state.signup_disposable_domains,
        state.signup_generated_avatars,
        state.signup_welcome_delivery,
        state.ldap.is_some(),
        (state.oidc_login.is_some(), &providers),
    )
    .await
}

async fn native_login_page(State(state): State<Arc<Login>>, headers: HeaderMap) -> Response {
    match native_session(&state, &headers).await {
        Ok(Some(_)) => native_redirect("/"),
        Ok(None) => {
            let signup = signup_available(&state, &headers).await;
            let mut response = native_login_form(&state, &headers, StatusCode::OK, signup);
            if state.sessions.has_session_cookie(&headers) {
                response
                    .headers_mut()
                    .append(header::SET_COOKIE, state.sessions.delete_cookie_header());
            }
            response
        }
        Err(status) => status.into_response(),
    }
}

async fn native_home(State(state): State<Arc<Login>>, headers: HeaderMap) -> Response {
    match native_session(&state, &headers).await {
        Ok(Some(user)) if state.native_web.is_some() => {
            let (token, cookie) = csrf_for_page(&state.sessions, &headers);
            let Ok(database) = state.database.client().await else {
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            };
            match state
                .native_web
                .as_ref()
                .expect("native home configured")
                .page(&database, user, state.realm_id, &token, cookie)
                .await
            {
                Ok(response) => response,
                Err(error) => {
                    eprintln!("Native browser home lookup failed: {error}");
                    StatusCode::SERVICE_UNAVAILABLE.into_response()
                }
            }
        }
        Ok(Some(_)) if state.native_messaging.is_some() => native_redirect(messaging_page::PATH),
        Ok(Some(_)) => {
            let (token, cookie) = csrf_for_page(&state.sessions, &headers);
            native_page(
                StatusCode::OK,
                "Signed in",
                &format!(
                    r#"<form method="post" action="{LOGOUT}">
                <input type="hidden" name="csrfmiddlewaretoken" value="{token}">
                <button type="submit">Sign out</button></form>"#
                ),
                cookie,
            )
        }
        Ok(None) => native_redirect(SHORT_LOGIN),
        Err(status) => status.into_response(),
    }
}

async fn native_messages(State(state): State<Arc<Login>>, headers: HeaderMap) -> Response {
    match native_session(&state, &headers).await {
        Ok(Some(user_id)) => {
            let (token, cookie) = csrf_for_page(&state.sessions, &headers);
            let messaging = state
                .native_messaging
                .expect("native messages route configured");
            messaging_page::page(user_id, &token, messaging, cookie)
        }
        Ok(None) => native_redirect(SHORT_LOGIN),
        Err(status) => status.into_response(),
    }
}

async fn native_recipients(
    State(state): State<Arc<Login>>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    #[derive(Serialize)]
    struct Recipients {
        result: &'static str,
        recipients: Vec<DirectRecipient>,
    }

    let response = async {
        let actor = native_session(&state, &headers)
            .await?
            .ok_or(StatusCode::UNAUTHORIZED)?;
        let form = Form::from_query(uri.query()).map_err(|_| StatusCode::BAD_REQUEST)?;
        let name = form.value("query").unwrap_or_default().trim();
        if name.len() > 256 || name.contains('\0') {
            return Err(StatusCode::BAD_REQUEST);
        }
        let database = state
            .database
            .client()
            .await
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
        let recipients = search_direct_recipients(&*database, actor, state.realm_id, name)
            .await
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
        let body = serde_json::to_string(&Recipients {
            result: "success",
            recipients,
        })
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
        Ok(([(header::CONTENT_TYPE, "application/json")], body))
    }
    .await;
    let mut response = match response {
        Ok(body) => body.into_response(),
        Err(status) => status.into_response(),
    };
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static(NEVER_CACHE));
    response
}

async fn native_logout(State(state): State<Arc<Login>>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let headers = &parts.headers;
    if !native_host(&state, headers)
        || parts.uri.query().is_some()
        || headers.contains_key(header::AUTHORIZATION)
        || headers.get_all(header::COOKIE).iter().count() > 1
        || headers.get_all(header::ORIGIN).iter().count() > 1
        || headers.get_all(header::REFERER).iter().count() > 1
        || headers
            .get(header::CONTENT_TYPE)
            .is_none_or(|value| value != "application/x-www-form-urlencoded")
    {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let Ok(body) = to_bytes(body, 8192).await else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let Ok(form) = Form::from_urlencoded(None, &body) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    if WebPostScheme::Https
        .validate(
            headers,
            state.sessions.unique_csrf_cookie(headers),
            form.post_value("csrfmiddlewaretoken"),
        )
        .is_err()
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    let unavailable = || StatusCode::SERVICE_UNAVAILABLE.into_response();
    let Ok(mut writer) = state.database.writer().await else {
        return unavailable();
    };
    let Ok(tx) = writer.transaction().await else {
        return unavailable();
    };
    let revoked = match state
        .sessions
        .revoke_session(
            &tx,
            headers,
            &state.realm_subdomain,
            &[EMAIL_BACKEND, super::browser_external_auth::BACKEND],
            LogoutMode::Native,
        )
        .await
    {
        Ok(Some(revoked)) => revoked,
        Ok(None) => return StatusCode::UNAUTHORIZED.into_response(),
        Err(_) => return unavailable(),
    };
    let changed = state.logout_signals.as_ref().zip(revoked.call_credentials);
    if let Some((signals, credentials)) = &changed
        && let Err(error) = signals.cache.invalidate(&credentials.cache).await
    {
        eprintln!("Could not invalidate the profile cache during browser logout: {error}");
    }
    if tx.commit().await.is_err() {
        return unavailable();
    }
    if let Some((signals, credentials)) = changed {
        if let Err(error) = signals.cache.invalidate(&credentials.cache).await {
            eprintln!("Could not invalidate the profile cache after browser logout: {error}");
        }
        for provider in credentials.providers {
            if let Err(error) = signals
                .activity
                .notify_event(
                    credentials.realm,
                    &[credentials.actor],
                    provider.cleared_event(),
                )
                .await
            {
                eprintln!(
                    "Could not deliver a cleared call credential event after browser logout: {error}"
                );
            }
        }
    }
    let mut response = native_redirect(SHORT_LOGIN);
    response
        .headers_mut()
        .append(header::SET_COOKIE, state.sessions.delete_cookie_header());
    response
}

pub(super) fn csrf_for_page(
    sessions: &Sessions,
    headers: &HeaderMap,
) -> (String, Option<HeaderValue>) {
    if let Some(token) = sessions
        .unique_csrf_cookie(headers)
        .and_then(csrf::form_token_for_cookie)
    {
        return (token, None);
    }
    let (secret, token) = csrf::new_cookie_and_form_token();
    (
        token,
        Some(sessions.csrf_cookie_header(&secret, SystemTime::now())),
    )
}

fn native_login_form(
    state: &Login,
    headers: &HeaderMap,
    status: StatusCode,
    public_signup: bool,
) -> Response {
    let (token, cookie) = csrf_for_page(&state.sessions, headers);
    let directory_login = state.ldap.as_ref().is_some_and(Directory::allows_usernames);
    let message = match status {
        StatusCode::OK => "",
        StatusCode::UNAUTHORIZED if directory_login => {
            r#"<p role="alert">Your email, username, or password is incorrect.</p>"#
        }
        StatusCode::UNAUTHORIZED => r#"<p role="alert">Your email or password is incorrect.</p>"#,
        StatusCode::FORBIDDEN => r#"<p role="alert">This sign-in form expired. Try again.</p>"#,
        StatusCode::TOO_MANY_REQUESTS => {
            r#"<p role="alert">Too many attempts. Try again later.</p>"#
        }
        StatusCode::SERVICE_UNAVAILABLE => {
            r#"<p role="alert">Sign-in is temporarily unavailable.</p>"#
        }
        _ if directory_login => r#"<p role="alert">Enter your email or username and password.</p>"#,
        _ => r#"<p role="alert">Enter a valid email address and password.</p>"#,
    };
    let (username_label, username_type) = if directory_login {
        ("Email or username", "text")
    } else {
        ("Email", "email")
    };
    let reset = if state.native_password_recovery.is_some() {
        format!(
            r#"<p><a href="{}">Forgot your password?</a></p>"#,
            native_password_recovery::START
        )
    } else {
        String::new()
    };
    let signup = if public_signup {
        r#"<p><a href="/register/">Create an account</a></p>"#
    } else {
        ""
    };
    let oidc = state
        .oidc_login
        .as_deref()
        .map_or_else(String::new, |path| {
            format!(r#"<p><a href="{path}">Sign in with OpenID Connect</a></p>"#)
        });
    let saml = state
        .saml_login
        .as_deref()
        .map_or_else(String::new, |path| {
            format!(r#"<p><a href="{path}">Sign in with SAML</a></p>"#)
        });
    let github = if state.github_login {
        let path = super::browser_external_auth::GITHUB_LOGIN;
        format!(r#"<p><a href="{path}">Sign in with GitHub</a></p>"#)
    } else {
        String::new()
    };
    let gitlab = if state.gitlab_login {
        let path = super::browser_external_auth::GITLAB_LOGIN;
        format!(r#"<p><a href="{path}">Sign in with GitLab</a></p>"#)
    } else {
        String::new()
    };
    let google = if state.google_login {
        let path = super::browser_external_auth::GOOGLE_LOGIN;
        format!(r#"<p><a href="{path}">Sign in with Google</a></p>"#)
    } else {
        String::new()
    };
    native_page(
        status,
        "Sign in",
        &format!(
            r#"{message}<form method="post" action="{LOGIN}">
        <input type="hidden" name="csrfmiddlewaretoken" value="{token}">
        <label>{username_label} <input type="{username_type}" name="username" autocomplete="username" required></label>
        <label>Password <input type="password" name="password" autocomplete="current-password" required></label>
        <button type="submit">Sign in</button></form>{oidc}{saml}{github}{gitlab}{google}{reset}{signup}"#
        ),
        cookie,
    )
}

fn second_factor_form(
    state: &Login,
    headers: &HeaderMap,
    status: StatusCode,
    next: &str,
) -> Response {
    let (token, cookie) = csrf_for_page(&state.sessions, headers);
    let next = super::website_preview_metadata::escaped_text(next).replace('"', "&quot;");
    let message = if status == StatusCode::UNAUTHORIZED {
        r#"<p role="alert">The verification code was incorrect or has expired.</p>"#
    } else {
        "<p>Enter your authenticator code or a backup code to finish signing in.</p>"
    };
    native_page(
        status,
        "Verify your sign-in",
        &format!(
            r#"{message}<form method="post" action="{LOGIN}">
        <input type="hidden" name="csrfmiddlewaretoken" value="{token}">
        <input type="hidden" name="next" value="{next}">
        <label>Email or username <input name="username" autocomplete="username" required></label>
        <label>Password <input type="password" name="password" autocomplete="current-password" required></label>
        <label>Verification code <input name="otp_token" autocomplete="one-time-code" required></label>
        <button type="submit">Sign in</button></form>"#
        ),
        cookie,
    )
}

pub(super) fn native_page(
    status: StatusCode,
    title: &str,
    content: &str,
    cookie: Option<HeaderValue>,
) -> Response {
    native_page_for_language(status, "en", title, title, content, cookie)
}

pub(super) fn native_page_for_language(
    status: StatusCode,
    language: &'static str,
    title: &str,
    heading: &str,
    content: &str,
    cookie: Option<HeaderValue>,
) -> Response {
    let direction = match language {
        "ar" | "ar-dz" | "ckb" | "fa" | "he" | "ug" | "ur" => r#" dir="rtl""#,
        _ => "",
    };
    let html = format!(
        r#"<!doctype html><html lang="{language}"{direction}><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{title} · Zulip</title>
<style>
body {{ font: 1rem system-ui, sans-serif; color: #17243b; background: #f0f3f8; margin: 0 }}
main {{ max-width: 24rem; margin: 10vh auto; padding: 2rem; background: white; border: 1px solid #d5deed; border-radius: .75rem }}
h1 {{ margin: 0 0 1.5rem; font-size: 1.65rem }}
label {{ display: block; margin: 1rem 0 }}
input {{ box-sizing: border-box; display: block; width: 100%; margin-top: .35rem; padding: .6rem; font: inherit }}
button {{ font: inherit; padding: .65rem 1.2rem; background: #214da2; color: white; border: none; border-radius: .3rem; cursor: pointer }}
:focus-visible {{ outline: .15rem solid #7a32a0; outline-offset: .15rem }}
[role=alert] {{ color: #93242d }}
@media (max-width: 480px) {{ main {{ margin: 2rem 1rem; padding: 1.25rem }} }}
</style></head><body><main><h1>{heading}</h1>{content}</main></body></html>"#
    );
    let mut response = (
        status,
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, NEVER_CACHE),
            (header::CONTENT_SECURITY_POLICY, "default-src 'none'; style-src 'unsafe-inline'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'"),
            (header::REFERRER_POLICY, "same-origin"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        html,
    ).into_response();
    if let Some(cookie) = cookie {
        response.headers_mut().append(header::SET_COOKIE, cookie);
    }
    response
}

pub(super) fn native_redirect(location: &str) -> Response {
    (
        StatusCode::FOUND,
        [
            (header::LOCATION, location),
            (header::CACHE_CONTROL, NEVER_CACHE),
        ],
    )
        .into_response()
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
