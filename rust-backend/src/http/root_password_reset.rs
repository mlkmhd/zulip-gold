use std::{collections::HashSet, error::Error, sync::Arc};

use axum::{
    Router,
    extract::State,
    http::{HeaderMap, HeaderValue, StatusCode, Uri, header},
    response::{IntoResponse, Response},
    routing::get,
};

use super::{
    remote_sso_start::{ordinary_browser, redirect_response},
    video_call_create::origin,
};

const PATH: &str = "/_zulip_rust/root-password-reset/accounts/password/reset/";
const DESTINATION: &str = "/accounts/go/?next=%2Faccounts%2Fpassword%2Freset%2F";

pub fn router(origins: Option<&str>) -> Result<Router, Box<dyn Error>> {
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
    Ok(Router::new()
        .route(PATH, get(redirect).fallback(fallback))
        .with_state(Arc::new(hosts)))
}

async fn redirect(
    State(hosts): State<Arc<HashSet<HeaderValue>>>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    if uri.path() != PATH
        || !headers
            .get(header::HOST)
            .is_some_and(|host| hosts.contains(host))
        || headers.get_all(header::HOST).iter().nth(1).is_some()
        || !ordinary_browser(&headers)
    {
        return fallback().await;
    }
    redirect_response(&headers, DESTINATION)
}

async fn fallback() -> Response {
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", "@zulip_django_root_password_reset")],
    )
        .into_response()
}
