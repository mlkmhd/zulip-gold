use std::{
    collections::{HashMap, HashSet},
    error::Error,
    fs,
    path::Path,
    sync::Arc,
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

use super::{
    WebPostScheme,
    database::Database,
    form::Form,
    locale::Locales,
    public_settings::anonymous_home_login_path,
    remote_sso_start::{django_query, localized_redirect_response, redirect_response},
    video_call_create::origin,
};

const PREFIX: &str = "/_zulip_rust/realm-selector";
const PATH: &str = "/accounts/go/";
const MAX_FORM_BYTES: usize = 8192;
const MAX_FORM_FIELDS: usize = 1000;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    origin: String,
    login_path: String,
    csrf_cookie_name: String,
    realm_origins: HashMap<String, String>,
    #[serde(default)]
    languages: Vec<String>,
}

struct Selector {
    database: Database,
    host: HeaderValue,
    csrf_cookie_name: String,
    destinations: HashMap<String, String>,
    languages: HashSet<&'static str>,
}

pub async fn router(dsn: &str, path: &Path) -> Result<Router, Box<dyn Error>> {
    let config: Config = serde_json::from_str(&fs::read_to_string(path)?)?;
    let host =
        https_host(&config.origin).ok_or("Realm selector requires a canonical HTTPS origin")?;
    if !anonymous_home_login_path(&config.login_path)
        || config.csrf_cookie_name.is_empty()
        || !config
            .csrf_cookie_name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte))
    {
        return Err("Realm selector requires a local login path and a CSRF cookie name".into());
    }
    let destinations = config
        .realm_origins
        .into_iter()
        .map(|(subdomain, origin)| {
            if !valid_subdomain(&subdomain) || https_host(&origin).is_none() {
                return Err(
                    "Realm selector destinations require subdomains and canonical HTTPS origins",
                );
            }
            Ok((subdomain, format!("{origin}{}", config.login_path)))
        })
        .collect::<Result<_, _>>()?;
    let languages = config
        .languages
        .iter()
        .map(|code| {
            Locales::supported_language(code)
                .filter(|&language| language == code)
                .ok_or("Realm selector requires exact Django language codes")
        })
        .collect::<Result<_, _>>()?;
    let state = Selector {
        database: Database::connect(dsn, true).await?,
        host: HeaderValue::from_str(host)?,
        csrf_cookie_name: config.csrf_cookie_name,
        destinations,
        languages,
    };
    Ok(Router::new()
        .route(&format!("{PREFIX}{PATH}"), post(select).fallback(fallback))
        .route(
            &format!("{PREFIX}/{{language}}{PATH}"),
            post(select).fallback(fallback),
        )
        .with_state(Arc::new(state)))
}

fn https_host(value: &str) -> Option<&str> {
    value
        .strip_prefix("https://")
        .filter(|_| origin(value).as_deref() == Some(value))
}

fn valid_subdomain(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 40
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

fn language(path: &str, languages: &HashSet<&'static str>) -> Option<Option<&'static str>> {
    let path = path.strip_prefix(PREFIX)?;
    if path == PATH {
        return Some(None);
    }
    let code = path.strip_prefix('/')?.strip_suffix(PATH)?;
    languages.get(code).copied().map(Some)
}

async fn select(State(state): State<Arc<Selector>>, request: Request) -> Response {
    let Some(language) = language(request.uri().path(), &state.languages) else {
        return fallback().await;
    };
    let headers = request.headers();
    if headers.get(header::HOST) != Some(&state.host)
        || headers
            .get(header::CONTENT_TYPE)
            .is_none_or(|value| value != "application/x-www-form-urlencoded")
        || [
            "host",
            "cookie",
            "content-length",
            "content-type",
            "origin",
            "referer",
            "x-csrftoken",
        ]
        .iter()
        .any(|name| headers.get_all(*name).iter().nth(1).is_some())
        || headers.contains_key(header::AUTHORIZATION)
        || headers.contains_key(header::TRANSFER_ENCODING)
        || headers.contains_key(header::CONTENT_ENCODING)
        || headers
            .get(header::CONTENT_LENGTH)
            .and_then(|length| length.to_str().ok()?.parse::<usize>().ok())
            .is_none_or(|length| length > MAX_FORM_BYTES)
        || request
            .uri()
            .query()
            .is_some_and(|query| query.len() > MAX_FORM_BYTES)
    {
        return fallback().await;
    }
    let (parts, body) = request.into_parts();
    let headers = parts.headers;
    // Restrict the pilot to the standard CSRF cookie, without session or language cookies.
    let cookie = headers
        .get(header::COOKIE)
        .and_then(|cookie| cookie.to_str().ok()?.split_once('='))
        .filter(|(name, token)| *name == state.csrf_cookie_name && token.len() == 32)
        .map(|(_, token)| token);
    let query = parts.uri.query();
    let Ok(body) = to_bytes(body, MAX_FORM_BYTES).await else {
        return fallback().await;
    };
    if !within_field_limit(query.unwrap_or("").as_bytes()) || !within_field_limit(&body) {
        return fallback().await;
    }
    let Ok(form) = Form::from_urlencoded(query, &body) else {
        return fallback().await;
    };
    if WebPostScheme::Https
        .validate(&headers, cookie, form.post_value("csrfmiddlewaretoken"))
        .is_err()
    {
        return fallback().await;
    }
    let Some(subdomain) = form.post_value("subdomain").map(str::trim) else {
        return fallback().await;
    };
    let Some(destination) = state.destinations.get(subdomain) else {
        return fallback().await;
    };
    let Ok(db) = state.database.client().await else {
        return fallback().await;
    };
    if !matches!(
        db.query_opt(
            "SELECT 1 FROM zulip.zerver_realm WHERE string_id = $1",
            &[&subdomain],
        )
        .await,
        Ok(Some(_)),
    ) {
        return fallback().await;
    }
    let next = form.value("next").filter(|next| !next.is_empty());
    let destination = if let Some(next) = next {
        let query = form_urlencoded::Serializer::new(String::new())
            .append_pair("next", next)
            .finish();
        format!("{destination}?{}", django_query(query))
    } else {
        destination.clone()
    };
    match language {
        Some(code) => localized_redirect_response(&destination, code),
        None => redirect_response(&headers, &destination),
    }
}

fn within_field_limit(encoded: &[u8]) -> bool {
    encoded
        .iter()
        .filter(|&&byte| byte == b'&')
        .nth(MAX_FORM_FIELDS - 1)
        .is_none()
}

async fn fallback() -> Response {
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", "@zulip_django_realm_selector")],
    )
        .into_response()
}
