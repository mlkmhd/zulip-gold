use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
    error::Error,
    sync::Arc,
};

use axum::{
    Router,
    extract::State,
    http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header},
    response::{IntoResponse, Response},
    routing::any,
};

use super::{locale::Locales, user_agent, video_call_create::origin};

pub(super) const PATH: &str = "/accounts/login/start/sso/";
const DESTINATION: &str = "/accounts/login/sso/";
const MAX_QUERY_BYTES: usize = 8192;
const MAX_QUERY_FIELDS: usize = 1000;
const LOCALIZED_PREFIX: &str = "/_zulip_rust/localized-remote-sso-start";

struct LocalizedPolicy {
    host: HeaderValue,
    languages: HashSet<&'static str>,
}

pub fn localized_router(
    canonical_origin: Option<&str>,
    languages: Option<&str>,
) -> Result<Router, Box<dyn Error>> {
    let policy = match (canonical_origin, languages) {
        (None, None) => None,
        (Some(canonical), Some(languages)) => {
            let host = canonical
                .strip_prefix("https://")
                .filter(|_| origin(canonical).as_deref() == Some(canonical))
                .ok_or("Localized REMOTE_USER redirects require a canonical HTTPS origin")?;
            let languages = languages
                .split(',')
                .map(|code| {
                    Locales::supported_language(code)
                        .filter(|&language| language == code)
                        .ok_or(
                            "Localized REMOTE_USER redirects require exact Django language codes",
                        )
                })
                .collect::<Result<_, _>>()?;
            Some(Arc::new(LocalizedPolicy {
                host: HeaderValue::from_str(host)?,
                languages,
            }))
        }
        _ => return Err("Localized REMOTE_USER redirects require an origin and languages".into()),
    };
    Ok(Router::new()
        .route(
            &format!("{LOCALIZED_PREFIX}/{{*path}}"),
            any(localized_redirect),
        )
        .with_state(policy))
}

async fn localized_redirect(
    State(policy): State<Option<Arc<LocalizedPolicy>>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    let Some(policy) = policy else {
        return fallback();
    };
    let Some(relative) = uri
        .path()
        .strip_prefix(LOCALIZED_PREFIX)
        .and_then(|path| path.strip_prefix('/'))
    else {
        return fallback();
    };
    let Some((language, _)) = relative.split_once('/') else {
        return fallback();
    };
    if relative.strip_prefix(language) != Some(PATH)
        || !policy.languages.contains(language)
        || !matches!(method, Method::GET | Method::HEAD)
        || headers.get(header::HOST) != Some(&policy.host)
        || headers.get_all(header::HOST).iter().nth(1).is_some()
        || !ordinary_browser(&headers)
    {
        return fallback();
    }
    let Some(location) = destination(uri.query().unwrap_or("")) else {
        return fallback();
    };
    // The unprefixed Django URL pattern wins when reversing the SSO endpoint.
    localized_redirect_response(&location, language)
}

pub(super) async fn redirect(uri: Uri, headers: HeaderMap) -> Response {
    if uri.path() != PATH || !ordinary_browser(&headers) {
        return fallback();
    }
    let Some(location) = destination(uri.query().unwrap_or("")) else {
        return fallback();
    };
    redirect_response(&headers, &location)
}

pub(super) fn ordinary_browser(headers: &HeaderMap) -> bool {
    if headers.contains_key(header::COOKIE)
        || headers.contains_key(header::AUTHORIZATION)
        || headers.contains_key(header::TRANSFER_ENCODING)
        || headers
            .get(header::CONTENT_LENGTH)
            .is_some_and(|value| value != "0")
        || headers.get_all(header::USER_AGENT).iter().nth(1).is_some()
    {
        return false;
    }
    if let Some(value) = headers.get(header::USER_AGENT) {
        let value = user_agent::decode(value);
        let Some(agent) = user_agent::parse(&value) else {
            return false;
        };
        if agent
            .name("name")
            .is_some_and(|name| name.as_str() == "ZulipElectron")
        {
            return false;
        }
    }
    true
}

pub(super) fn redirect_response(headers: &HeaderMap, location: &str) -> Response {
    response(
        location,
        Locales::for_request(headers),
        "Accept-Language, Cookie",
    )
}

pub(super) fn localized_redirect_response(location: &str, language: &str) -> Response {
    response(location, language, "Cookie")
}

fn response(location: &str, language: &str, vary: &str) -> Response {
    (
        StatusCode::FOUND,
        [
            (header::LOCATION, location),
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CONTENT_LANGUAGE, language),
            (header::VARY, vary),
        ],
    )
        .into_response()
}

fn destination(query: &str) -> Option<String> {
    if query.len() > MAX_QUERY_BYTES || query.split('&').count() > MAX_QUERY_FIELDS {
        return None;
    }
    let mut positions = HashMap::new();
    let mut fields: Vec<(Cow<'_, str>, Vec<Cow<'_, str>>)> = Vec::new();
    // QueryDict groups all values of a key at that key's first position.
    for (key, value) in form_urlencoded::parse(query.as_bytes()) {
        let index = *positions.entry(key.clone()).or_insert_with(|| {
            let index = fields.len();
            fields.push((key, Vec::new()));
            index
        });
        fields[index].1.push(value);
    }
    if fields.is_empty() {
        return Some(DESTINATION.to_owned());
    }
    let mut encoded = form_urlencoded::Serializer::new(String::new());
    for (key, values) in fields {
        for value in values {
            encoded.append_pair(&key, &value);
        }
    }
    // Match urllib.parse.quote_plus for the two characters where the safe sets differ.
    let encoded = django_query(encoded.finish());
    Some(format!("{DESTINATION}?{encoded}"))
}

pub(super) fn django_query(encoded: String) -> String {
    encoded.replace('*', "%2A").replace("%7E", "~")
}

fn fallback() -> Response {
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", "@zulip_django_remote_sso_start")],
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_query_values_and_preserves_django_query_order() {
        assert_eq!(destination("&&").as_deref(), Some(DESTINATION));
        assert_eq!(
            destination("next=%2F&flag&next=%23narrow%2F5&value=~%2A%2B+%2F").as_deref(),
            Some("/accounts/login/sso/?next=%2F&next=%23narrow%2F5&flag=&value=~%2A%2B+%2F")
        );
        assert!(destination(&"x&".repeat(MAX_QUERY_FIELDS)).is_none());
    }

    #[tokio::test]
    async fn delegates_the_desktop_login_flow() {
        let mut headers = HeaderMap::new();
        headers.insert(header::USER_AGENT, "ZulipElectron/5.0.0".parse().unwrap());
        let response = redirect(PATH.parse().unwrap(), headers).await;
        assert_eq!(response.status(), StatusCode::NOT_IMPLEMENTED);
        assert_eq!(
            response.headers()["x-accel-redirect"],
            "@zulip_django_remote_sso_start"
        );
    }
}
