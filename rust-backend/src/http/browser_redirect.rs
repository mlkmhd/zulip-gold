use std::{error::Error, sync::Arc};

use axum::{
    Router,
    extract::State,
    http::{HeaderMap, HeaderValue, StatusCode, Uri, header},
    response::{IntoResponse, Response},
    routing::get,
};

use super::{
    SessionConfig,
    database::Database,
    form::Form,
    locale::Locales,
    session::{SessionLookup, Sessions},
    video_call_create::origin,
};

const LOGIN: &str = "/accounts/login/";
const DESKTOP: &str = "/desktop_home/";

struct BrowserRedirect {
    database: Database,
    sessions: Sessions,
    origin: String,
    host: HeaderValue,
    subdomain: String,
}

pub async fn router(
    database: &str,
    session: SessionConfig<'_>,
    canonical_origin: &str,
    subdomain: &str,
) -> Result<Router, Box<dyn Error>> {
    let Some(host) = canonical_origin.strip_prefix("https://") else {
        return Err("Browser redirects require an HTTPS origin".into());
    };
    if origin(canonical_origin).as_deref() != Some(canonical_origin) || subdomain.is_empty() {
        return Err("Browser redirects require a canonical organization origin".into());
    }
    let state = BrowserRedirect {
        database: Database::connect(database, true).await?,
        sessions: Sessions::new(session)?,
        origin: canonical_origin.to_owned(),
        host: HeaderValue::from_str(host)?,
        subdomain: subdomain.to_owned(),
    };
    Ok(Router::new()
        .route(LOGIN, get(redirect))
        .route(DESKTOP, get(redirect))
        .with_state(Arc::new(state)))
}

async fn redirect(
    State(state): State<Arc<BrowserRedirect>>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    if headers.get(header::HOST) != Some(&state.host)
        || [header::HOST, header::COOKIE]
            .iter()
            .any(|name| headers.get_all(name).iter().nth(1).is_some())
        || headers.contains_key(header::AUTHORIZATION)
        || headers.contains_key(header::TRANSFER_ENCODING)
        || headers
            .get(header::CONTENT_LENGTH)
            .is_some_and(|value| value != "0")
    {
        return fallback();
    }
    let Some(location) = destination(&uri, &state.origin) else {
        return fallback();
    };
    let Ok(SessionLookup::User(user, _)) = state.sessions.lookup(&state.database, &headers).await
    else {
        return fallback();
    };
    if user.subdomain != state.subdomain || !user.active || user.realm_deactivated || user.is_bot {
        return fallback();
    }
    eprintln!(
        "Browser redirect {} ({}@{})",
        uri.path(),
        user.id,
        user.subdomain
    );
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

fn destination(uri: &Uri, origin: &str) -> Option<String> {
    let form = Form::from_query(uri.query()).ok()?;
    match uri.path() {
        DESKTOP => Some("/".to_owned()),
        LOGIN if form.ignored_parameters(&["next"]).is_empty() => {
            let next = form.value("next").unwrap_or("/");
            let path = next.split(['?', '#']).next()?;
            // Django also resolves relative paths and normalizes dot segments.
            if next.starts_with("//")
                || !(next.is_empty() || next.starts_with(['/', '#', '?']))
                || next.ends_with(['?', '#'])
                || next.contains("?#")
                || path.split('/').any(|part| matches!(part, "." | ".."))
                || !next
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"/-_.~?&=#:".contains(&byte))
            {
                return None;
            }
            Some(format!("{origin}{next}"))
        }
        _ => None,
    }
}

fn fallback() -> Response {
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", "@zulip_django_browser_redirect")],
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_django_destinations_for_supported_requests() {
        let origin = "https://zulip.testserver";
        for (request, expected) in [
            (LOGIN, Some("https://zulip.testserver/")),
            ("/accounts/login/?next=", Some("https://zulip.testserver")),
            (
                "/accounts/login/?next=%2Fhelp%3Fx%3D3",
                Some("https://zulip.testserver/help?x=3"),
            ),
            (
                "/accounts/login/?next=%23narrow/channel/7-test-here",
                Some("https://zulip.testserver#narrow/channel/7-test-here"),
            ),
            ("/desktop_home/?discard=x", Some("/")),
            ("/accounts/login/?preview=1", None),
            ("/accounts/login/?next=%2F%2Fexample.test", None),
            ("/accounts/login/?next=%2Fhelp%2F..%2Fapi%2F", None),
            ("/accounts/login/?next=https://example.test/", None),
            ("/fr/accounts/login/", None),
        ] {
            assert_eq!(
                destination(&request.parse().unwrap(), origin).as_deref(),
                expected,
                "{request}"
            );
        }
    }
}
