use std::{error::Error, fs, path::Path, sync::Arc, time::Duration};

use axum::{
    Router,
    extract::{Request, State},
    http::{HeaderValue, Method, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use ctutils::CtEq;
use rand::distr::{Alphanumeric, SampleString};
use redis::aio::{ConnectionManager, ConnectionManagerConfig};
use serde::{Deserialize, Serialize};
use tokio::sync::Semaphore;

use super::{
    ActivityConfig, Credential, ExternalSignIn, Form, Policy, SessionConfig, complete, configure,
    handoff_location, native_sign_in_error,
};
use super::{external_identity, github_provider, gitlab_provider, oidc_provider, oidc_signup};

const CALLBACK: &str = "/complete/oidc/";
const COOKIE: &str = "__Host-zulip-oidc";
pub const GITHUB_LOGIN: &str = "/accounts/login/social/github";
const GITHUB_SELECT: &str = "/complete/github/select/";
const GITHUB_SELECTION_COOKIE: &str = "__Host-zulip-github-select";
const GITHUB_CALLBACK: &str = "/complete/github/";
const GITHUB_COOKIE: &str = "__Host-zulip-github";
pub const GITLAB_LOGIN: &str = "/accounts/login/social/gitlab";
const GITLAB_CALLBACK: &str = "/complete/gitlab/";
const GITLAB_COOKIE: &str = "__Host-zulip-gitlab";
pub const GOOGLE_LOGIN: &str = "/accounts/login/social/google";
const GOOGLE_CALLBACK: &str = "/complete/google/";
const GOOGLE_COOKIE: &str = "__Host-zulip-google";
const STATE_AGE: u32 = 300;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    idp: String,
    #[serde(default)]
    enable_external_auth_id_auth: bool,
    provider: oidc_provider::Provider,
    session: Policy,
}

impl Settings {
    fn read(path: &Path) -> Result<Self, Box<dyn Error>> {
        let config: Self = serde_json::from_slice(&fs::read(path)?)?;
        if config.idp.is_empty()
            || config.idp.len() > 64
            || !config
                .idp
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte))
            || !provider_session(&config.session)
        {
            return Err("Invalid native OpenID Connect policy".into());
        }
        config
            .provider
            .validate()
            .map_err(|error| error as Box<dyn Error>)?;
        Ok(config)
    }

    fn login_path(&self) -> String {
        format!("/accounts/login/social/oidc/{}", self.idp)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GithubSettings {
    provider: github_provider::Provider,
    session: Policy,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GitlabSettings {
    provider: gitlab_provider::Provider,
    session: Policy,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GoogleSettings {
    provider: oidc_provider::Provider,
    session: Policy,
}

fn provider_session(session: &Policy) -> bool {
    session.jwt_key.is_none() && !session.handoff && !session.send_login_emails
}

enum Provider {
    Oidc(oidc_provider::Provider),
    Github(github_provider::Provider),
    Gitlab(gitlab_provider::Provider),
    Google(oidc_provider::Provider),
}

impl Provider {
    fn name(&self) -> &'static str {
        match self {
            Self::Oidc(_) => "OpenID Connect",
            Self::Github(_) => "GitHub",
            Self::Gitlab(_) => "GitLab",
            Self::Google(_) => "Google",
        }
    }

    fn callback(&self) -> &'static str {
        match self {
            Self::Oidc(_) => CALLBACK,
            Self::Github(_) => GITHUB_CALLBACK,
            Self::Gitlab(_) => GITLAB_CALLBACK,
            Self::Google(_) => GOOGLE_CALLBACK,
        }
    }

    fn cookie_name(&self) -> &'static str {
        match self {
            Self::Oidc(_) => COOKIE,
            Self::Github(_) => GITHUB_COOKIE,
            Self::Gitlab(_) => GITLAB_COOKIE,
            Self::Google(_) => GOOGLE_COOKIE,
        }
    }

    fn pending_key(&self, state: &str, browser: &str) -> String {
        let prefix = match self {
            Self::Oidc(_) => "native_oidc",
            Self::Github(_) => "native_github",
            Self::Gitlab(_) => "native_gitlab",
            Self::Google(_) => "native_google",
        };
        format!("{prefix}:{state}:{browser}")
    }

    fn realm_auth_method(&self) -> Option<&'static str> {
        match self {
            Self::Oidc(_) => None,
            Self::Github(_) => Some("GitHub"),
            Self::Gitlab(_) => Some("GitLab"),
            Self::Google(_) => Some("Google"),
        }
    }

    fn disabled(&self) -> Response {
        native_sign_in_error(
            StatusCode::FORBIDDEN,
            match self {
                Self::Oidc(_) => "OpenID Connect sign-in is disabled for this organization.",
                Self::Github(_) => "GitHub sign-in is disabled for this organization.",
                Self::Gitlab(_) => "GitLab sign-in is disabled for this organization.",
                Self::Google(_) => "Google sign-in is disabled for this organization.",
            },
        )
    }

    fn authorization_issuer(&self) -> Option<&str> {
        match self {
            Self::Oidc(provider) | Self::Google(provider) => Some(provider.issuer()),
            Self::Github(_) => None,
            Self::Gitlab(_) => None,
        }
    }

    fn invalid(&self) -> Response {
        native_sign_in_error(
            StatusCode::BAD_REQUEST,
            match self {
                Self::Oidc(_) => "Invalid OpenID Connect sign-in",
                Self::Github(_) => "Invalid GitHub sign-in",
                Self::Gitlab(_) => "Invalid GitLab sign-in",
                Self::Google(_) => "Invalid Google sign-in",
            },
        )
    }

    fn unavailable(&self) -> Response {
        native_sign_in_error(
            StatusCode::SERVICE_UNAVAILABLE,
            match self {
                Self::Oidc(_) => "OpenID Connect sign-in is unavailable",
                Self::Github(_) => "GitHub sign-in is unavailable",
                Self::Gitlab(_) => "GitLab sign-in is unavailable",
                Self::Google(_) => "Google sign-in is unavailable",
            },
        )
    }
}

struct Login {
    sign_in: ExternalSignIn,
    identity_policy: Option<external_identity::Policy>,
    signup: Option<oidc_signup::Policy>,
    provider: Provider,
    pending: ConnectionManager,
    callback: String,
    slots: Arc<Semaphore>,
}

#[derive(Deserialize, Serialize)]
struct Pending {
    #[serde(default)]
    signup: bool,
    #[serde(default)]
    invitation: Option<String>,
    nonce: Option<String>,
    verifier: String,
    redirect: String,
}

pub fn login_path(policy: &Path) -> Result<String, Box<dyn Error>> {
    Ok(Settings::read(policy)?.login_path())
}

pub fn signup_policy(policy: &Path) -> Result<oidc_signup::Policy, Box<dyn Error>> {
    let settings = Settings::read(policy)?;
    Ok(oidc_signup::Policy::new(
        &settings.idp,
        settings.provider.issuer(),
        settings.enable_external_auth_id_auth,
        settings.session.realm_id,
    ))
}

pub fn social_signup_policy(
    policy: &Path,
    provider: &str,
) -> Result<oidc_signup::Policy, Box<dyn Error>> {
    #[derive(Deserialize)]
    struct BrowserPolicy {
        session: Policy,
    }
    let policy: BrowserPolicy = serde_json::from_slice(&fs::read(policy)?)?;
    let realm = policy.session.realm_id;
    match provider {
        "google" => Ok(oidc_signup::Policy::google(realm)),
        "github" => Ok(oidc_signup::Policy::github(realm)),
        "gitlab" => Ok(oidc_signup::Policy::gitlab(realm)),
        _ => Err("Unsupported native signup provider".into()),
    }
}

pub async fn router(
    database: &str,
    session: SessionConfig<'_>,
    activity: ActivityConfig<'_>,
    redis_url: &str,
    policy: &Path,
    native_browser: (&str, &str),
    (profiles, signup_enabled): (Option<&Path>, bool),
) -> Result<Router, Box<dyn Error>> {
    let settings = Settings::read(policy)?;
    let login_path = settings.login_path();
    let signup = signup_enabled.then(|| {
        oidc_signup::Policy::new(
            &settings.idp,
            settings.provider.issuer(),
            settings.enable_external_auth_id_auth,
            settings.session.realm_id,
        )
    });
    let identity_policy = if settings.enable_external_auth_id_auth {
        let profiles =
            profiles.ok_or("OpenID Connect external identity requires native profiles")?;
        Some(external_identity::Policy::load(
            external_identity::method_name(&settings.idp, settings.provider.issuer()),
            profiles,
        )?)
    } else {
        None
    };
    let sign_in = configure(
        database,
        session,
        activity,
        settings.session,
        Some(native_browser),
        identity_policy.is_some(),
    )
    .await?;
    provider_router(
        sign_in,
        &login_path,
        Provider::Oidc(settings.provider),
        redis_url,
        identity_policy,
        signup,
    )
    .await
}

pub async fn github_router(
    database: &str,
    session: SessionConfig<'_>,
    activity: ActivityConfig<'_>,
    redis_url: &str,
    policy: &Path,
    native_browser: (&str, &str),
    signup_enabled: bool,
) -> Result<Router, Box<dyn Error>> {
    let settings: GithubSettings = serde_json::from_slice(&fs::read(policy)?)?;
    if !provider_session(&settings.session) {
        return Err("Invalid native GitHub session policy".into());
    }
    settings
        .provider
        .validate()
        .map_err(|error| error as Box<dyn Error>)?;
    let sign_in = configure(
        database,
        session,
        activity,
        settings.session,
        Some(native_browser),
        false,
    )
    .await?;
    let signup = signup_enabled.then(|| oidc_signup::Policy::github(sign_in.realm_id));
    provider_router(
        sign_in,
        GITHUB_LOGIN,
        Provider::Github(settings.provider),
        redis_url,
        None,
        signup,
    )
    .await
}

pub async fn gitlab_router(
    database: &str,
    session: SessionConfig<'_>,
    activity: ActivityConfig<'_>,
    redis_url: &str,
    policy: &Path,
    native_browser: (&str, &str),
    signup_enabled: bool,
) -> Result<Router, Box<dyn Error>> {
    let settings: GitlabSettings = serde_json::from_slice(&fs::read(policy)?)?;
    if !provider_session(&settings.session) {
        return Err("Invalid native GitLab session policy".into());
    }
    settings
        .provider
        .validate()
        .map_err(|error| error as Box<dyn Error>)?;
    let sign_in = configure(
        database,
        session,
        activity,
        settings.session,
        Some(native_browser),
        false,
    )
    .await?;
    let signup = signup_enabled.then(|| oidc_signup::Policy::gitlab(sign_in.realm_id));
    provider_router(
        sign_in,
        GITLAB_LOGIN,
        Provider::Gitlab(settings.provider),
        redis_url,
        None,
        signup,
    )
    .await
}

pub async fn google_router(
    database: &str,
    session: SessionConfig<'_>,
    activity: ActivityConfig<'_>,
    redis_url: &str,
    policy: &Path,
    native_browser: (&str, &str),
    signup_enabled: bool,
) -> Result<Router, Box<dyn Error>> {
    let settings: GoogleSettings = serde_json::from_slice(&fs::read(policy)?)?;
    if !provider_session(&settings.session) {
        return Err("Invalid native Google session policy".into());
    }
    settings
        .provider
        .validate()
        .map_err(|error| error as Box<dyn Error>)?;
    let sign_in = configure(
        database,
        session,
        activity,
        settings.session,
        Some(native_browser),
        false,
    )
    .await?;
    let signup = signup_enabled.then(|| oidc_signup::Policy::google(sign_in.realm_id));
    provider_router(
        sign_in,
        GOOGLE_LOGIN,
        Provider::Google(settings.provider),
        redis_url,
        None,
        signup,
    )
    .await
}

async fn provider_router(
    sign_in: ExternalSignIn,
    login_path: &str,
    provider: Provider,
    redis_url: &str,
    identity_policy: Option<external_identity::Policy>,
    signup: Option<oidc_signup::Policy>,
) -> Result<Router, Box<dyn Error>> {
    let pending = redis::Client::open(redis_url)?;
    if pending.get_connection_info().redis_settings().db() != 0 {
        return Err(format!(
            "Native {} uses the private authentication Redis database",
            provider.name()
        )
        .into());
    }
    let pending = ConnectionManager::new_with_config(
        pending,
        ConnectionManagerConfig::new()
            .set_number_of_retries(1)
            .set_connection_timeout(Some(Duration::from_secs(5)))
            .set_response_timeout(Some(Duration::from_secs(5))),
    )
    .await?;
    let mut routes = Router::new()
        .route(login_path, get(start))
        .route(provider.callback(), get(callback_login));
    if let Some(signup) = &signup {
        routes = routes.route(&signup.path, get(start));
    }
    if matches!(&provider, Provider::Github(_)) {
        routes = routes.route(GITHUB_SELECT, post(select_github_account));
    }
    Ok(routes.with_state(Arc::new(Login {
        callback: format!("{}{}", sign_in.origin, provider.callback()),
        sign_in,
        provider,
        identity_policy,
        signup,
        pending,
        slots: Arc::new(Semaphore::new(8)),
    })))
}

async fn start(State(state): State<Arc<Login>>, request: Request) -> Response {
    if !valid_request(&state, &request) {
        return state.provider.invalid();
    }
    if let Some(method) = state.provider.realm_auth_method() {
        match provider_sign_in_enabled(&state.sign_in, method).await {
            Ok(true) => {}
            Ok(false) => return state.provider.disabled(),
            Err(_) => return state.provider.unavailable(),
        }
    }
    let Ok(form) = Form::from_query(request.uri().query()) else {
        return state.provider.invalid();
    };
    let Some(redirect) = handoff_location(&state.sign_in.origin, form.value("next").unwrap_or("/"))
    else {
        return state.provider.invalid();
    };
    let Ok(slot) = Arc::clone(&state.slots).try_acquire_owned() else {
        return state.provider.unavailable();
    };
    let signup = state
        .signup
        .as_ref()
        .is_some_and(|policy| policy.path == request.uri().path());
    let invitation = if signup {
        let value = form
            .value("multiuse_object_key")
            .filter(|key| !key.is_empty());
        if value.is_some_and(|key| !super::super::user_reads::native_signup::valid_key(key)) {
            return state.provider.invalid();
        }
        value.map(str::to_owned)
    } else {
        None
    };
    let login = Arc::clone(&state);
    let Ok(Ok((location, authorization_state, pending))) = tokio::task::spawn_blocking(move || {
        let _slot = slot;
        match &login.provider {
            Provider::Oidc(provider) | Provider::Google(provider) => {
                provider.authorize(&login.callback).map(|auth| {
                    (
                        auth.location,
                        auth.state,
                        Pending {
                            signup,
                            invitation,
                            nonce: Some(auth.nonce),
                            verifier: auth.verifier,
                            redirect,
                        },
                    )
                })
            }
            Provider::Github(provider) => oauth_pending(
                provider.authorize(&login.callback),
                redirect,
                signup,
                invitation,
            ),
            Provider::Gitlab(provider) => oauth_pending(
                provider.authorize(&login.callback),
                redirect,
                signup,
                invitation,
            ),
        }
    })
    .await
    else {
        return state.provider.unavailable();
    };
    let browser = Alphanumeric.sample_string(&mut rand::rng(), 32);
    let key = state.provider.pending_key(&authorization_state, &browser);
    let pending = serde_json::to_vec(&pending).expect("External sign-in state serializes");
    if redis::cmd("SETEX")
        .arg(&key)
        .arg(STATE_AGE)
        .arg(pending)
        .query_async::<()>(&mut state.pending.clone())
        .await
        .is_err()
    {
        return state.provider.unavailable();
    }
    (
        StatusCode::FOUND,
        [
            (header::LOCATION, location),
            (
                header::SET_COOKIE,
                cookie(state.provider.cookie_name(), &browser, STATE_AGE),
            ),
            (header::CACHE_CONTROL, "no-store".to_owned()),
            (header::REFERRER_POLICY, "no-referrer".to_owned()),
        ],
    )
        .into_response()
}

async fn callback_login(State(state): State<Arc<Login>>, request: Request) -> Response {
    if !valid_request(&state, &request) {
        return state.provider.invalid();
    }
    let Some((code, authorization_state)) =
        parse_callback(request.uri().query(), state.provider.authorization_issuer())
    else {
        return state.provider.invalid();
    };
    let Some(token) = browser_cookie(request.headers(), state.provider.cookie_name()) else {
        return state.provider.invalid();
    };
    let Ok(slot) = Arc::clone(&state.slots).try_acquire_owned() else {
        return state.provider.unavailable();
    };
    let pending: Option<Vec<u8>> = match redis::cmd("GETDEL")
        .arg(state.provider.pending_key(&authorization_state, token))
        .query_async(&mut state.pending.clone())
        .await
    {
        Ok(pending) => pending,
        Err(_) => return state.provider.unavailable(),
    };
    let Some(Pending {
        signup,
        invitation,
        nonce,
        verifier,
        redirect,
    }) = pending
        .as_deref()
        .and_then(|value| serde_json::from_slice(value).ok())
    else {
        return state.provider.invalid();
    };
    let login = Arc::clone(&state);
    let mut response = match tokio::task::spawn_blocking(move || {
        let _slot = slot;
        match &login.provider {
            Provider::Oidc(provider) | Provider::Google(provider) => {
                let email_verification = if matches!(login.provider, Provider::Google(_)) {
                    oidc_provider::EmailVerification::RequireVerified
                } else {
                    oidc_provider::EmailVerification::RejectExplicitlyUnverified
                };
                provider
                    .authenticate(
                        &login.callback,
                        code,
                        nonce.ok_or("Missing OpenID Connect nonce")?,
                        verifier,
                        email_verification,
                    )
                    .map(Identity::Oidc)
            }
            Provider::Github(provider) => provider
                .authenticate(&login.callback, code, verifier)
                .map(Identity::Github),
            Provider::Gitlab(provider) => provider
                .authenticate(&login.callback, code, verifier)
                .map(Identity::Gitlab),
        }
    })
    .await
    {
        Ok(Ok(Identity::Oidc(identity))) => {
            let credential = if matches!(state.provider, Provider::Google(_)) {
                Credential::Google(&identity.email)
            } else {
                let bound = state
                    .identity_policy
                    .as_ref()
                    .map(|policy| external_identity::Bound {
                        policy,
                        subject: &identity.subject,
                    });
                Credential::Oidc(&identity.email, bound)
            };
            let response = complete(&state.sign_in, request.headers(), &redirect, credential).await;
            register(
                &state,
                response,
                &identity.email,
                Some(&identity.subject),
                &redirect,
                (signup, invitation.as_deref()),
            )
            .await
        }
        Ok(Ok(Identity::Github(emails))) => {
            github_complete(
                &state,
                request.headers(),
                &redirect,
                emails,
                (signup, invitation),
            )
            .await
        }
        Ok(Ok(Identity::Gitlab(email))) => {
            let response = complete(
                &state.sign_in,
                request.headers(),
                &redirect,
                Credential::Gitlab(&email),
            )
            .await;
            register(
                &state,
                response,
                &email,
                None,
                &redirect,
                (signup, invitation.as_deref()),
            )
            .await
        }
        _ => state.provider.invalid(),
    };
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.append(
        header::SET_COOKIE,
        cookie(state.provider.cookie_name(), "", 0)
            .parse()
            .expect("static external sign-in cookie"),
    );
    response
}

async fn register(
    state: &Login,
    response: Response,
    email: &str,
    subject: Option<&str>,
    redirect: &str,
    (signup, invitation): (bool, Option<&str>),
) -> Response {
    if !signup || response.status() != StatusCode::FORBIDDEN {
        return response;
    }
    let Some(policy) = &state.signup else {
        return response;
    };
    match policy
        .create(&state.sign_in, email, subject, redirect, invitation, None)
        .await
    {
        Ok(Some(registration)) => registration,
        Ok(None) => response,
        Err(_) => state.provider.unavailable(),
    }
}

fn oauth_pending(
    authorization: Result<super::oauth_https::Authorization, Box<dyn Error + Send + Sync>>,
    redirect: String,
    signup: bool,
    invitation: Option<String>,
) -> Result<(String, String, Pending), Box<dyn Error + Send + Sync>> {
    let authorization = authorization?;
    Ok((
        authorization.location,
        authorization.state,
        Pending {
            signup,
            invitation,
            nonce: None,
            verifier: authorization.verifier,
            redirect,
        },
    ))
}

fn valid_request(state: &Login, request: &Request) -> bool {
    let headers = request.headers();
    let mut hosts = headers.get_all(header::HOST).iter();
    request.method() == Method::GET
        && request
            .uri()
            .query()
            .is_none_or(|query| query.len() <= 8192)
        && hosts.next() == Some(&state.sign_in.host)
        && hosts.next().is_none()
        && !headers.contains_key(header::AUTHORIZATION)
        && !headers.contains_key(header::TRANSFER_ENCODING)
        && headers
            .get(header::CONTENT_LENGTH)
            .is_none_or(|value| value == "0")
}

fn parse_callback(query: Option<&str>, issuer: Option<&str>) -> Option<(String, String)> {
    let mut code = None;
    let mut state = None;
    let mut source = None;
    for (name, value) in form_urlencoded::parse(query?.as_bytes()) {
        match name.as_ref() {
            "code" if code.is_none() && !value.is_empty() => code = Some(value.into_owned()),
            "state"
                if state.is_none()
                    && (22..=128).contains(&value.len())
                    && value
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte)) =>
            {
                state = Some(value.into_owned());
            }
            "iss" if source.is_none() && Some(value.as_ref()) == issuer => {
                source = Some(value.into_owned())
            }
            "code" | "state" | "iss" | "error" => return None,
            _ => {}
        }
    }
    Some((code?, state?))
}

fn cookie(name: &str, token: &str, age: u32) -> String {
    format!("{name}={token}; Max-Age={age}; Path=/; Secure; HttpOnly; SameSite=Lax")
}

enum Identity {
    Oidc(oidc_provider::Identity),
    Github(Vec<String>),
    Gitlab(String),
}

async fn github_complete(
    state: &Login,
    headers: &axum::http::HeaderMap,
    redirect: &str,
    emails: Vec<String>,
    (signup, invitation): (bool, Option<String>),
) -> Response {
    let Ok(database) = state.sign_in.database.client().await else {
        return state.provider.unavailable();
    };
    let matching = database.query(
        "SELECT u.delivery_email FROM zulip.zerver_userprofile AS u
         JOIN zulip.zerver_realm AS r ON r.id = u.realm_id
         WHERE r.id = $1 AND r.string_id = $2 AND NOT r.deactivated
           AND u.is_active AND NOT u.is_bot AND NOT u.is_mirror_dummy
           AND EXISTS (
               SELECT 1 FROM zulip.zerver_realmauthenticationmethod AS method
               WHERE method.realm_id = r.id AND method.name = 'GitHub'
           )
           AND upper(u.delivery_email::text) = ANY(SELECT upper(email) FROM unnest($3::text[]) AS email)
         ORDER BY u.id",
        &[&state.sign_in.realm_id, &state.sign_in.realm_subdomain, &emails],
    ).await;
    let Ok(rows) = matching else {
        return state.provider.unavailable();
    };
    let Ok(matching) = rows
        .iter()
        .map(|row| row.try_get::<_, String>(0))
        .collect::<Result<Vec<_>, _>>()
    else {
        return state.provider.unavailable();
    };
    let (candidates, registration) = if matching.is_empty() && signup {
        (emails, true)
    } else {
        (matching, false)
    };
    match candidates.as_slice() {
        [] => native_sign_in_error(
            StatusCode::FORBIDDEN,
            "An active account is required for GitHub sign-in.",
        ),
        [email] => {
            let response =
                complete(&state.sign_in, headers, redirect, Credential::Github(email)).await;
            register(
                state,
                response,
                email,
                None,
                redirect,
                (registration, invitation.as_deref()),
            )
            .await
        }
        _ => github_account_choice(state, redirect, candidates, (registration, invitation)).await,
    }
}

pub(super) async fn provider_sign_in_enabled(
    state: &ExternalSignIn,
    method: &str,
) -> Result<bool, Box<dyn Error + Send + Sync>> {
    let database = state.database.client().await?;
    Ok(database
        .query_one(
            "SELECT EXISTS (
             SELECT FROM zulip.zerver_realm AS r
             JOIN zulip.zerver_realmauthenticationmethod AS method ON method.realm_id = r.id
             WHERE r.id = $1 AND r.string_id = $2 AND NOT r.deactivated AND method.name = $3
         )",
            &[&state.realm_id, &state.realm_subdomain, &method],
        )
        .await?
        .try_get(0)?)
}

#[derive(Deserialize, Serialize)]
struct GithubSelection {
    csrf: String,
    emails: Vec<String>,
    redirect: String,
    #[serde(default)]
    signup: bool,
    #[serde(default)]
    invitation: Option<String>,
}

pub(super) fn browser_cookie<'a>(
    headers: &'a axum::http::HeaderMap,
    cookie_name: &str,
) -> Option<&'a str> {
    let mut cookies = headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|item| item.trim().split_once('='))
        .filter_map(|(name, value)| (name == cookie_name).then_some(value));
    let token = cookies.next()?;
    (token.len() == 32
        && token.bytes().all(|byte| byte.is_ascii_alphanumeric())
        && cookies.next().is_none())
    .then_some(token)
}

async fn github_account_choice(
    state: &Login,
    redirect: &str,
    emails: Vec<String>,
    (signup, invitation): (bool, Option<String>),
) -> Response {
    let (browser, csrf) = {
        let mut rng = rand::rng();
        (
            Alphanumeric.sample_string(&mut rng, 32),
            Alphanumeric.sample_string(&mut rng, 32),
        )
    };
    let selection = GithubSelection {
        csrf,
        emails,
        redirect: redirect.to_owned(),
        signup,
        invitation,
    };
    let json = serde_json::to_vec(&selection).expect("GitHub account choice serializes");
    if redis::cmd("SETEX")
        .arg(format!("native_github_choice:{browser}"))
        .arg(STATE_AGE)
        .arg(json)
        .query_async::<()>(&mut state.pending.clone())
        .await
        .is_err()
    {
        return state.provider.unavailable();
    }
    let mut content = format!(
        r#"<h1>Choose an account</h1><form action="{GITHUB_SELECT}" method="post"><input type="hidden" name="csrf" value="{}">"#,
        selection.csrf,
    );
    for (index, email) in selection.emails.iter().enumerate() {
        let address = email
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;");
        use std::fmt::Write as _;
        let _ = write!(
            content,
            r#"<p><button name="account" value="{index}">{address}</button></p>"#
        );
    }
    content.push_str("</form>");
    super::super::browser_login::native_page(
        StatusCode::OK,
        "Choose an account",
        &content,
        cookie(GITHUB_SELECTION_COOKIE, &browser, STATE_AGE)
            .parse()
            .ok(),
    )
}

async fn select_github_account(State(state): State<Arc<Login>>, request: Request) -> Response {
    let headers = request.headers().clone();
    let mut hosts = headers.get_all(header::HOST).iter();
    let mut origins = headers.get_all(header::ORIGIN).iter();
    if hosts.next() != Some(&state.sign_in.host)
        || hosts.next().is_some()
        || origins.next().and_then(|origin| origin.to_str().ok())
            != Some(state.sign_in.origin.as_str())
        || origins.next().is_some()
        || headers.contains_key(header::AUTHORIZATION)
        || headers.contains_key(header::TRANSFER_ENCODING)
    {
        return state.provider.invalid();
    }
    let Some(browser) = browser_cookie(&headers, GITHUB_SELECTION_COOKIE) else {
        return state.provider.invalid();
    };
    let Ok(form) = Form::parse(request).await else {
        return state.provider.invalid();
    };
    let Some(csrf) = form.post_value("csrf").filter(|value| value.len() == 32) else {
        return state.provider.invalid();
    };
    let Some(index) = form
        .post_value("account")
        .and_then(|value| value.parse::<usize>().ok())
    else {
        return state.provider.invalid();
    };
    let key = format!("native_github_choice:{browser}");
    let fetched: Option<Vec<u8>> = match redis::cmd("GETDEL")
        .arg(key)
        .query_async(&mut state.pending.clone())
        .await
    {
        Ok(data) => data,
        Err(_) => return state.provider.unavailable(),
    };
    let Some(selection): Option<GithubSelection> = fetched
        .as_deref()
        .and_then(|data| serde_json::from_slice(data).ok())
    else {
        return state.provider.invalid();
    };
    if !bool::from(csrf.as_bytes().ct_eq(selection.csrf.as_bytes())) {
        return state.provider.invalid();
    }
    let Some(email) = selection.emails.get(index) else {
        return state.provider.invalid();
    };
    let response = complete(
        &state.sign_in,
        &headers,
        &selection.redirect,
        Credential::Github(email),
    )
    .await;
    let mut response = register(
        &state,
        response,
        email,
        None,
        &selection.redirect,
        (selection.signup, selection.invitation.as_deref()),
    )
    .await;
    response.headers_mut().append(
        header::SET_COOKIE,
        cookie(GITHUB_SELECTION_COOKIE, "", 0)
            .parse()
            .expect("static GitHub selection cookie"),
    );
    response
}
