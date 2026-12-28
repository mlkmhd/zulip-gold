use std::{error::Error, fs, path::Path, sync::Arc, time::Duration};

use axum::{
    Router,
    extract::{Request, State},
    http::{HeaderValue, Method, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use rand::distr::{Alphanumeric, SampleString};
use redis::aio::{ConnectionManager, ConnectionManagerConfig};
use serde::{Deserialize, Serialize};
use tokio::sync::Semaphore;

use super::oidc_provider::Provider;
use super::{
    ActivityConfig, Credential, ExternalSignIn, Form, Policy, SessionConfig, complete, configure,
    handoff_location, native_sign_in_error,
};

const CALLBACK: &str = "/complete/oidc/";
const COOKIE: &str = "__Host-zulip-oidc";
const STATE_AGE: u32 = 300;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    idp: String,
    provider: Provider,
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
            || config.session.jwt_key.is_some()
            || config.session.handoff
            || config.session.send_login_emails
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

struct Login {
    sign_in: ExternalSignIn,
    provider: Provider,
    pending: ConnectionManager,
    callback: String,
    slots: Arc<Semaphore>,
}

#[derive(Deserialize, Serialize)]
struct Pending {
    nonce: String,
    verifier: String,
    redirect: String,
}

pub fn login_path(policy: &Path) -> Result<String, Box<dyn Error>> {
    Ok(Settings::read(policy)?.login_path())
}

pub async fn router(
    database: &str,
    session: SessionConfig<'_>,
    activity: ActivityConfig<'_>,
    redis_url: &str,
    policy: &Path,
    native_browser: (&str, &str),
) -> Result<Router, Box<dyn Error>> {
    let settings = Settings::read(policy)?;
    let login_path = settings.login_path();
    let sign_in = configure(
        database,
        session,
        activity,
        settings.session,
        Some(native_browser),
    )
    .await?;
    let callback = format!("{}{CALLBACK}", sign_in.origin);
    let pending = redis::Client::open(redis_url)?;
    if pending.get_connection_info().redis_settings().db() != 0 {
        return Err("Native OpenID Connect uses the private authentication Redis database".into());
    }
    let pending = ConnectionManager::new_with_config(
        pending,
        ConnectionManagerConfig::new()
            .set_number_of_retries(1)
            .set_connection_timeout(Some(Duration::from_secs(5)))
            .set_response_timeout(Some(Duration::from_secs(5))),
    )
    .await?;
    Ok(Router::new()
        .route(&login_path, get(start))
        .route(CALLBACK, get(callback_login))
        .with_state(Arc::new(Login {
            sign_in,
            provider: settings.provider,
            pending,
            callback,
            slots: Arc::new(Semaphore::new(8)),
        })))
}

async fn start(State(state): State<Arc<Login>>, request: Request) -> Response {
    if !valid_request(&state, &request) {
        return invalid();
    }
    let Ok(form) = Form::from_query(request.uri().query()) else {
        return invalid();
    };
    let Some(redirect) = handoff_location(&state.sign_in.origin, form.value("next").unwrap_or("/"))
    else {
        return invalid();
    };
    let Ok(slot) = Arc::clone(&state.slots).try_acquire_owned() else {
        return unavailable();
    };
    let login = Arc::clone(&state);
    let Ok(Ok(authorization)) = tokio::task::spawn_blocking(move || {
        let _slot = slot;
        login.provider.authorize(&login.callback)
    })
    .await
    else {
        return unavailable();
    };
    let browser = Alphanumeric.sample_string(&mut rand::rng(), 32);
    let key = pending_key(&authorization.state, &browser);
    let pending = serde_json::to_vec(&Pending {
        nonce: authorization.nonce,
        verifier: authorization.verifier,
        redirect,
    })
    .expect("OpenID Connect state serializes");
    if redis::cmd("SETEX")
        .arg(&key)
        .arg(STATE_AGE)
        .arg(pending)
        .query_async::<()>(&mut state.pending.clone())
        .await
        .is_err()
    {
        return unavailable();
    }
    (
        StatusCode::FOUND,
        [
            (header::LOCATION, authorization.location),
            (header::SET_COOKIE, cookie(&browser, STATE_AGE)),
            (header::CACHE_CONTROL, "no-store".to_owned()),
            (header::REFERRER_POLICY, "no-referrer".to_owned()),
        ],
    )
        .into_response()
}

async fn callback_login(State(state): State<Arc<Login>>, request: Request) -> Response {
    if !valid_request(&state, &request) {
        return invalid();
    }
    let Some((code, authorization_state)) =
        parse_callback(request.uri().query(), state.provider.issuer())
    else {
        return invalid();
    };
    let mut browser = request
        .headers()
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|item| item.trim().split_once('='))
        .filter_map(|(name, value)| (name == COOKIE).then_some(value));
    let Some(token) = browser.next().filter(|token| {
        token.len() == 32 && token.bytes().all(|byte| byte.is_ascii_alphanumeric())
    }) else {
        return invalid();
    };
    if browser.next().is_some() {
        return invalid();
    }
    let Ok(slot) = Arc::clone(&state.slots).try_acquire_owned() else {
        return unavailable();
    };
    let pending: Option<Vec<u8>> = match redis::cmd("GETDEL")
        .arg(pending_key(&authorization_state, token))
        .query_async(&mut state.pending.clone())
        .await
    {
        Ok(pending) => pending,
        Err(_) => return unavailable(),
    };
    let Some(Pending {
        nonce,
        verifier,
        redirect,
    }) = pending
        .as_deref()
        .and_then(|value| serde_json::from_slice(value).ok())
    else {
        return invalid();
    };
    let login = Arc::clone(&state);
    let mut response = match tokio::task::spawn_blocking(move || {
        let _slot = slot;
        login
            .provider
            .authenticate(&login.callback, code, nonce, verifier)
    })
    .await
    {
        Ok(Ok(email)) => {
            complete(
                &state.sign_in,
                request.headers(),
                &redirect,
                Credential::Oidc(&email),
            )
            .await
        }
        _ => invalid(),
    };
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.append(
        header::SET_COOKIE,
        cookie("", 0).parse().expect("static OpenID Connect cookie"),
    );
    response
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

fn parse_callback(query: Option<&str>, issuer: &str) -> Option<(String, String)> {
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
            "iss" if source.is_none() && value == issuer => source = Some(value.into_owned()),
            "code" | "state" | "iss" | "error" => return None,
            _ => {}
        }
    }
    Some((code?, state?))
}

fn pending_key(state: &str, browser: &str) -> String {
    format!("native_oidc:{state}:{browser}")
}

fn cookie(token: &str, age: u32) -> String {
    format!("{COOKIE}={token}; Max-Age={age}; Path=/; Secure; HttpOnly; SameSite=Lax")
}

fn invalid() -> Response {
    native_sign_in_error(StatusCode::BAD_REQUEST, "Invalid OpenID Connect sign-in")
}

fn unavailable() -> Response {
    native_sign_in_error(
        StatusCode::SERVICE_UNAVAILABLE,
        "OpenID Connect sign-in is unavailable",
    )
}
