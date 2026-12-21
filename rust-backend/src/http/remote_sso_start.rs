use std::{borrow::Cow, collections::HashMap};

use axum::{
    http::{HeaderMap, StatusCode, Uri, header},
    response::{IntoResponse, Response},
};

use super::{locale::Locales, user_agent};

pub(super) const PATH: &str = "/accounts/login/start/sso/";
const DESTINATION: &str = "/accounts/login/sso/";
const MAX_QUERY_BYTES: usize = 8192;
const MAX_QUERY_FIELDS: usize = 1000;

pub(super) async fn redirect(uri: Uri, headers: HeaderMap) -> Response {
    if uri.path() != PATH
        || headers.contains_key(header::COOKIE)
        || headers.contains_key(header::AUTHORIZATION)
        || headers.contains_key(header::TRANSFER_ENCODING)
        || headers
            .get(header::CONTENT_LENGTH)
            .is_some_and(|value| value != "0")
        || headers.get_all(header::USER_AGENT).iter().nth(1).is_some()
    {
        return fallback();
    }
    if let Some(value) = headers.get(header::USER_AGENT) {
        let value = user_agent::decode(value);
        let Some(agent) = user_agent::parse(&value) else {
            return fallback();
        };
        if agent
            .name("name")
            .is_some_and(|name| name.as_str() == "ZulipElectron")
        {
            return fallback();
        }
    }
    let Some(location) = destination(uri.query().unwrap_or("")) else {
        return fallback();
    };
    (
        StatusCode::FOUND,
        [
            (header::LOCATION, location.as_str()),
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CONTENT_LANGUAGE, Locales::for_request(&headers)),
            (header::VARY, "Accept-Language, Cookie"),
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
    let encoded = encoded.finish().replace('*', "%2A").replace("%7E", "~");
    Some(format!("{DESTINATION}?{encoded}"))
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
