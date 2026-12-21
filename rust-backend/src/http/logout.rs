use std::{error::Error, path::Path, sync::Arc};

use axum::{
    Router,
    extract::{Request, State},
    http::{HeaderValue, StatusCode, Uri, header},
    response::{IntoResponse, Response},
    routing::post,
};

use super::{
    SessionConfig, WebPostScheme, database::Database, form::Form, locale::Locales,
    session::Sessions,
};
use crate::user_profile_cache::Manifest;

const PATH: &str = "/accounts/logout/";
const CACHE_PREFIX: &str = "django.contrib.sessions.cached_db";

pub struct Config<'a> {
    pub host: &'a str,
    pub realm: &'a str,
    pub login_path: &'a str,
    pub cache_manifest: &'a Path,
    pub scheme: WebPostScheme,
}

struct Logout {
    database: Database,
    sessions: Sessions,
    cache: Manifest,
    host: HeaderValue,
    realm: String,
    login_path: HeaderValue,
    scheme: WebPostScheme,
}

pub async fn router(
    database: &str,
    session: SessionConfig<'_>,
    config: Config<'_>,
) -> Result<Router, Box<dyn Error>> {
    let host: axum::http::uri::Authority = config.host.parse()?;
    let login_path: Uri = config.login_path.parse()?;
    if host.host().is_empty()
        || !host.host().bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'-' | b'.')
        })
        || host.as_str().contains('@')
        || login_path.scheme().is_some()
        || login_path.authority().is_some()
        || !config.login_path.starts_with('/')
        || config.login_path.starts_with("//")
        || config.login_path.contains('\\')
    {
        return Err("Logout requires a canonical host and a local login path".into());
    }

    let state = Logout {
        database: Database::connect(database, false).await?,
        sessions: Sessions::new(session)?,
        cache: Manifest::load(config.cache_manifest)?,
        host: HeaderValue::from_str(config.host)?,
        realm: config.realm.to_owned(),
        login_path: HeaderValue::from_str(config.login_path)?,
        scheme: config.scheme,
    };
    Ok(Router::new()
        .route(PATH, post(logout))
        .with_state(Arc::new(state)))
}

fn fallback() -> Response {
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", "@zulip_django_logout")],
    )
        .into_response()
}

fn is_candidate(request: &Request, host: &HeaderValue) -> bool {
    let headers = request.headers();
    request.uri().path_and_query().map(|value| value.as_str()) == Some(PATH)
        && headers.get(header::HOST) == Some(host)
        && ![
            "host",
            "origin",
            "referer",
            "cookie",
            "content-type",
            "x-csrftoken",
        ]
        .iter()
        .any(|name| headers.get_all(*name).iter().nth(1).is_some())
        && !headers.contains_key(header::AUTHORIZATION)
        && !headers.contains_key(header::CONTENT_ENCODING)
        && headers
            .get(header::CONTENT_TYPE)
            .is_none_or(|value| value == "application/x-www-form-urlencoded")
}

async fn logout(State(state): State<Arc<Logout>>, request: Request) -> Response {
    if !is_candidate(&request, &state.host) {
        return fallback();
    }

    let headers = request.headers();
    let language = Locales::for_request(headers);
    let headers = headers.clone();
    let Ok(form) = Form::parse_without_uploads(request).await else {
        return fallback();
    };
    if state
        .scheme
        .validate(
            &headers,
            state.sessions.csrf_cookie(&headers),
            form.post_value("csrfmiddlewaretoken"),
        )
        .is_err()
    {
        return fallback();
    }

    let Ok(mut writer) = state.database.writer().await else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let Ok(tx) = writer.transaction().await else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let key = match state
        .sessions
        .revoke_email_session(&tx, &headers, &state.realm)
        .await
    {
        Ok(Some(key)) => key,
        Ok(None) => return fallback(),
        Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
    };
    if tx.commit().await.is_err() {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    drop(writer);
    if state
        .cache
        .invalidate_suffixes(&[format!("{CACHE_PREFIX}{key}")])
        .await
        .is_err()
    {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }

    (
        StatusCode::FOUND,
        [
            (header::LOCATION, state.login_path.clone()),
            (header::SET_COOKIE, state.sessions.delete_cookie_header()),
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("text/html; charset=utf-8"),
            ),
            (header::CONTENT_LANGUAGE, HeaderValue::from_static(language)),
            (
                header::VARY,
                HeaderValue::from_static("Accept-Language, Cookie"),
            ),
        ],
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use axum::body::Body;

    use super::*;

    #[test]
    fn only_canonical_unambiguous_logout_requests_enter_the_session_handler() {
        let host = HeaderValue::from_static("zulip.testserver");
        let mut request = axum::http::Request::post(PATH)
            .header(header::HOST, &host)
            .header(header::ORIGIN, "https://zulip.testserver")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::empty())
            .unwrap();
        assert!(is_candidate(&request, &host));

        *request.uri_mut() = "/accounts/logout/?next=/".parse().unwrap();
        assert!(!is_candidate(&request, &host));
        *request.uri_mut() = PATH.parse().unwrap();
        assert!(!is_candidate(
            &request,
            &HeaderValue::from_static("other.testserver")
        ));

        request.headers_mut().append(
            header::ORIGIN,
            HeaderValue::from_static("https://other.testserver"),
        );
        assert!(!is_candidate(&request, &host));
    }
}
