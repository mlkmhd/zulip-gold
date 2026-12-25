use std::{collections::HashSet, error::Error, sync::Arc};

use axum::{
    Router,
    extract::State,
    http::{HeaderMap, HeaderValue, StatusCode, Uri, header},
    response::{IntoResponse, Response},
    routing::get,
};

use super::{
    locale::Locales,
    remote_sso_start::{localized_redirect_response, ordinary_browser, redirect_response},
    video_call_create::origin,
};

const PREFIX: &str = "/_zulip_rust/root-password-reset";
const PATH: &str = "/accounts/password/reset/";
const DESTINATION: &str = "/accounts/go/?next=%2Faccounts%2Fpassword%2Freset%2F";

struct Policy {
    hosts: HashSet<HeaderValue>,
    languages: HashSet<&'static str>,
}

pub fn router(origins: Option<&str>, languages: Option<&str>) -> Result<Router, Box<dyn Error>> {
    if origins.is_none() && languages.is_some() {
        return Err("Root password reset languages require HTTPS origins".into());
    }
    let hosts = origins
        .into_iter()
        .flat_map(|origins| origins.split(','))
        .map(|canonical| -> Result<_, Box<dyn Error>> {
            let host = canonical
                .strip_prefix("https://")
                .filter(|_| origin(canonical).as_deref() == Some(canonical))
                .ok_or("Root password reset redirects require canonical HTTPS origins")?;
            Ok(HeaderValue::from_str(host)?)
        })
        .collect::<Result<HashSet<_>, _>>()?;
    let languages = languages
        .into_iter()
        .flat_map(|languages| languages.split(','))
        .map(|code| {
            Locales::supported_language(code)
                .filter(|&language| language == code)
                .ok_or("Root password reset redirects require exact Django language codes")
        })
        .collect::<Result<_, _>>()?;
    Ok(Router::new()
        .route(&format!("{PREFIX}{PATH}"), get(redirect).fallback(fallback))
        .route(
            &format!("{PREFIX}/{{language}}{PATH}"),
            get(redirect).fallback(fallback),
        )
        .with_state(Arc::new(Policy { hosts, languages })))
}

async fn redirect(State(policy): State<Arc<Policy>>, uri: Uri, headers: HeaderMap) -> Response {
    if !headers
        .get(header::HOST)
        .is_some_and(|host| policy.hosts.contains(host))
        || headers.get_all(header::HOST).iter().nth(1).is_some()
        || !ordinary_browser(&headers)
    {
        return fallback().await;
    }
    let Some(path) = uri.path().strip_prefix(PREFIX) else {
        return fallback().await;
    };
    if path == PATH {
        return redirect_response(&headers, DESTINATION);
    }
    if let Some(language) = path
        .strip_prefix('/')
        .and_then(|path| path.strip_suffix(PATH))
        && policy.languages.contains(language)
    {
        return localized_redirect_response(DESTINATION, language);
    }
    fallback().await
}

async fn fallback() -> Response {
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", "@zulip_django_root_password_reset")],
    )
        .into_response()
}
