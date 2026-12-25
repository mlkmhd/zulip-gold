use std::{collections::HashSet, error::Error, sync::Arc};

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
    public_settings::anonymous_home_login_path,
    remote_sso_start::django_query,
    session::{SessionLookup, Sessions},
    video_call_create::origin,
};

const LOGIN: &str = "/accounts/login/";
const SHORT_LOGIN: &str = "/login/";
const DESKTOP: &str = "/desktop_home/";
const DEACTIVATION: &str = "/accounts/deactivated/";

struct BrowserRedirect {
    database: Database,
    sessions: Sessions,
    origin: String,
    host: HeaderValue,
    subdomain: String,
    desktop_login_path: Option<String>,
    deactivation_login_path: Option<String>,
    languages: HashSet<String>,
}

pub async fn router(
    database: &str,
    session: SessionConfig<'_>,
    canonical_origin: &str,
    subdomain: &str,
) -> Result<Router, Box<dyn Error>> {
    router_with_anonymous_desktop(database, session, canonical_origin, subdomain, None).await
}

pub async fn router_with_anonymous_desktop(
    database: &str,
    session: SessionConfig<'_>,
    canonical_origin: &str,
    subdomain: &str,
    desktop_login_path: Option<&str>,
) -> Result<Router, Box<dyn Error>> {
    router_with_languages(
        database,
        session,
        canonical_origin,
        subdomain,
        desktop_login_path,
        None,
    )
    .await
}

pub async fn router_with_languages(
    database: &str,
    session: SessionConfig<'_>,
    canonical_origin: &str,
    subdomain: &str,
    desktop_login_path: Option<&str>,
    languages: Option<&str>,
) -> Result<Router, Box<dyn Error>> {
    router_with_deactivation(
        database,
        session,
        canonical_origin,
        subdomain,
        desktop_login_path,
        languages,
        None,
    )
    .await
}

pub async fn router_with_deactivation(
    database: &str,
    session: SessionConfig<'_>,
    canonical_origin: &str,
    subdomain: &str,
    desktop_login_path: Option<&str>,
    languages: Option<&str>,
    deactivation_login_path: Option<&str>,
) -> Result<Router, Box<dyn Error>> {
    let Some(host) = canonical_origin.strip_prefix("https://") else {
        return Err("Browser redirects require an HTTPS origin".into());
    };
    if origin(canonical_origin).as_deref() != Some(canonical_origin) || subdomain.is_empty() {
        return Err("Browser redirects require a canonical organization origin".into());
    }
    if desktop_login_path.is_some_and(|path| !anonymous_home_login_path(path)) {
        return Err("The anonymous desktop redirect requires a local login path".into());
    }
    if deactivation_login_path
        .is_some_and(|path| !matches!(path, LOGIN | SHORT_LOGIN | "/devlogin/"))
    {
        return Err("The deactivation notice redirect requires a supported login path".into());
    }
    let languages = languages
        .into_iter()
        .flat_map(|list| list.split(','))
        .map(|language| {
            if Locales::supported_language(language) == Some(language) {
                Ok(language.to_owned())
            } else {
                Err("Browser redirects require exact Django language codes")
            }
        })
        .collect::<Result<_, _>>()?;
    let state = BrowserRedirect {
        database: Database::connect(database, true).await?,
        sessions: Sessions::new(session)?,
        origin: canonical_origin.to_owned(),
        host: HeaderValue::from_str(host)?,
        subdomain: subdomain.to_owned(),
        desktop_login_path: desktop_login_path.map(str::to_owned),
        deactivation_login_path: deactivation_login_path.map(str::to_owned),
        languages,
    };
    Ok(Router::new()
        .route(LOGIN, get(redirect))
        .route(SHORT_LOGIN, get(redirect))
        .route(DESKTOP, get(redirect))
        .route(
            DEACTIVATION,
            get(redirect).fallback(|| async { fallback() }),
        )
        .route("/{language}/accounts/login/", get(redirect))
        .route("/{language}/login/", get(redirect))
        .route("/{language}/desktop_home/", get(redirect))
        .route(
            "/{language}/accounts/deactivated/",
            get(redirect).fallback(|| async { fallback() }),
        )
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
    let Some((path, language)) = browser_path(uri.path(), &state.languages) else {
        return fallback();
    };
    if path == DEACTIVATION {
        return match &state.deactivation_login_path {
            Some(location)
                if !headers.contains_key(header::COOKIE) && active_realm(&state).await =>
            {
                redirect_response(&headers, language, location)
            }
            _ => fallback(),
        };
    }
    if path == DESKTOP
        && !headers.contains_key(header::COOKIE)
        && let Some(path) = &state.desktop_login_path
    {
        let Some(location) = anonymous_desktop_destination(&uri, path) else {
            return fallback();
        };
        return if active_realm(&state).await {
            redirect_response(&headers, language, &location)
        } else {
            fallback()
        };
    }
    let Some(location) = destination(path, &uri, &state.origin) else {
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
    redirect_response(&headers, language, &location)
}

async fn active_realm(state: &BrowserRedirect) -> bool {
    let Ok(db) = state.database.client().await else {
        return false;
    };
    matches!(
        db.query_opt(
            "SELECT 1 FROM zulip.zerver_realm WHERE string_id = $1 AND NOT deactivated",
            &[&state.subdomain],
        )
        .await,
        Ok(Some(_))
    )
}

fn browser_path<'a>(
    path: &'a str,
    languages: &HashSet<String>,
) -> Option<(&'a str, Option<&'a str>)> {
    if matches!(path, DESKTOP | LOGIN | SHORT_LOGIN | DEACTIVATION) {
        return Some((path, None));
    }
    let tail = path.strip_prefix('/')?;
    let (language, _) = tail.split_once('/')?;
    let path = tail.strip_prefix(language)?;
    (languages.contains(language) && matches!(path, DESKTOP | LOGIN | SHORT_LOGIN | DEACTIVATION))
        .then_some((path, Some(language)))
}

fn redirect_response(headers: &HeaderMap, language: Option<&str>, location: &str) -> Response {
    let (language, vary) = match language {
        Some(code) => (code, "Cookie"),
        None => (Locales::for_request(headers), "Accept-Language, Cookie"),
    };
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

fn anonymous_desktop_destination(uri: &Uri, login_path: &str) -> Option<String> {
    let query = uri.query().filter(|query| !query.is_empty());
    if query.is_some_and(|query| {
        query.len() > 2048
            || !query.bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || b"-_.~/%[]=:;$&()+,!?*@'".contains(&byte)
            })
    }) {
        return None;
    }
    let next = if query.is_some() {
        uri.path_and_query()?.as_str()
    } else {
        uri.path()
    };
    let encoded = form_urlencoded::Serializer::new(String::new())
        .append_pair("next", next)
        .finish();
    Some(format!(
        "{login_path}?{}",
        django_query(encoded).replace("%2F", "/")
    ))
}

fn destination(path: &str, uri: &Uri, origin: &str) -> Option<String> {
    let form = Form::from_query(uri.query()).ok()?;
    match path {
        DESKTOP => Some("/".to_owned()),
        LOGIN | SHORT_LOGIN if form.ignored_parameters(&["next"]).is_empty() => {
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
                {
                    let uri: Uri = request.parse().unwrap();
                    destination(uri.path(), &uri, origin)
                }
                .as_deref(),
                expected,
                "{request}"
            );
        }
    }

    #[test]
    fn localized_redirects_use_only_enabled_literal_prefixes() {
        let languages = HashSet::from(["fr".to_owned(), "pt-br".to_owned()]);
        for (path, expected) in [
            ("/fr/accounts/login/", Some((LOGIN, Some("fr")))),
            ("/pt-br/desktop_home/", Some((DESKTOP, Some("pt-br")))),
            ("/fr/login/", Some((SHORT_LOGIN, Some("fr")))),
            (
                "/fr/accounts/deactivated/",
                Some((DEACTIVATION, Some("fr"))),
            ),
            ("/de/accounts/deactivated/", None),
            (LOGIN, Some((LOGIN, None))),
            ("/de/login/", None),
            ("/fr-CA/login/", None),
            ("/%66r/login/", None),
            ("/fr/login", None),
            ("/fr/api/", None),
        ] {
            assert_eq!(browser_path(path, &languages), expected);
        }
        let uri = "/fr/desktop_home/?x=a+b&y=%2F".parse().unwrap();
        assert_eq!(
            anonymous_desktop_destination(&uri, LOGIN).as_deref(),
            Some("/accounts/login/?next=/fr/desktop_home/%3Fx%3Da%2Bb%26y%3D%252F")
        );
    }
}
