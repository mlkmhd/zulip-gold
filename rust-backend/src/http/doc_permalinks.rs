use std::{
    collections::{HashMap, HashSet},
    error::Error,
    sync::{Arc, LazyLock},
};

use axum::{
    Router,
    extract::{Path, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header},
    response::{IntoResponse, Response},
    routing::{any, get},
};
use serde::Deserialize;

use super::{locale::Locales, video_call_create::origin};

pub(super) const PATH: &str = "/doc-permalinks/{doc_id}";
pub(super) const LEGACY_PREFIX: &str = "/_zulip_rust/documentation-redirect";
const DEPLOYMENT_PREFIX: &str = "/_zulip_rust/deployment-redirect";

static DESTINATIONS: LazyLock<HashMap<&str, &str>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../../zerver/lib/doc_permalinks.json"))
        .expect("valid documentation permalinks")
});

#[derive(Deserialize)]
struct LegacyRedirects {
    api: HashMap<String, String>,
    policies: HashMap<String, String>,
    help: HashMap<String, String>,
    integration_categories: Vec<String>,
    corporate_landing: HashMap<String, String>,
    self_hosted_landing: HashMap<String, String>,
}

static LEGACY_REDIRECTS: LazyLock<LegacyRedirects> = LazyLock::new(|| {
    serde_json::from_str(include_str!(
        "../../../zerver/lib/documentation_redirects.json"
    ))
    .expect("valid documentation redirects")
});

pub(super) fn legacy_router() -> Router<Locales> {
    let redirects = &*LEGACY_REDIRECTS;
    let mut destinations = redirects.help.clone();
    destinations.extend(redirects.policies.clone());
    destinations.extend(redirects.api.clone());
    let mut router = Router::new()
        .route("/integrations/doc/{name}", get(integration_redirect))
        .route("/integrations/doc/{name}/", get(integration_redirect));
    for path in [
        "/{language}/integrations/doc/{name}",
        "/{language}/integrations/doc/{name}/",
        "/{language}/integrations/{category}",
    ] {
        router = router.route(
            path,
            get(localized_integration_redirect).fallback(|| async { legacy_fallback() }),
        );
    }
    for (path, target) in destinations {
        router = router.route(&path, get(move |headers| legacy_redirect(target, headers)));
    }
    for slug in &redirects.integration_categories {
        let target = format!("/integrations/category/{slug}");
        router = router.route(
            &format!("/integrations/{slug}"),
            get(move |uri, headers| redirect_with_query(target, uri, headers)),
        );
    }
    router
}

struct DeploymentRedirect {
    host: HeaderValue,
    destinations: &'static HashMap<String, String>,
    languages: HashSet<&'static str>,
}

impl DeploymentRedirect {
    fn destination(
        &self,
        path: &str,
        headers: &HeaderMap,
    ) -> Option<(&'static str, &'static str, &'static str)> {
        if let Some(location) = self.destinations.get(path) {
            return Some((
                location,
                Locales::for_request(headers),
                "Accept-Language, Cookie",
            ));
        }
        let relative = path.strip_prefix('/')?;
        let (prefix, _) = relative.split_once('/')?;
        let language = *self.languages.get(prefix)?;
        let location = self.destinations.get(relative.strip_prefix(language)?)?;
        Some((location, language, "Cookie"))
    }
}

pub fn deployment_redirect_router(
    canonical_origin: Option<&str>,
    deployment: Option<&str>,
    languages: Option<&str>,
) -> Result<Router, Box<dyn Error>> {
    if languages.is_some() && deployment != Some("corporate") {
        return Err("Deployment redirect languages require corporate mode".into());
    }
    let languages = languages
        .into_iter()
        .flat_map(|list| list.split(','))
        .map(|code| {
            Locales::supported_language(code)
                .filter(|&language| language == code)
                .ok_or("Deployment redirects require exact Django language codes")
        })
        .collect::<Result<_, _>>()?;
    let policy = match (canonical_origin, deployment) {
        (None, None) => None,
        (Some(canonical), Some(mode)) => {
            let host = canonical
                .strip_prefix("https://")
                .filter(|_| origin(canonical).as_deref() == Some(canonical))
                .ok_or("Deployment redirects require a canonical HTTPS origin")?;
            let redirects = match mode {
                "corporate" => &LEGACY_REDIRECTS.corporate_landing,
                "self-hosted" => &LEGACY_REDIRECTS.self_hosted_landing,
                _ => {
                    return Err("Deployment redirects require corporate or self-hosted mode".into());
                }
            };
            Some(Arc::new(DeploymentRedirect {
                host: HeaderValue::from_str(host)?,
                destinations: redirects,
                languages,
            }))
        }
        _ => return Err("Deployment redirects require both an origin and a mode".into()),
    };
    Ok(Router::new()
        .route(
            &format!("{DEPLOYMENT_PREFIX}/{{*path}}"),
            any(deployment_redirect),
        )
        .with_state(policy))
}

async fn deployment_redirect(
    State(policy): State<Option<Arc<DeploymentRedirect>>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    if let Some(policy) = policy
        && matches!(method, Method::GET | Method::HEAD)
        && headers.get(header::HOST) == Some(&policy.host)
        && headers.get_all(header::HOST).iter().nth(1).is_none()
        && anonymous(&headers)
        && !headers.contains_key(header::TRANSFER_ENCODING)
        && headers
            .get(header::CONTENT_LENGTH)
            .is_none_or(|value| value == "0")
        && let Some(path) = uri.path().strip_prefix(DEPLOYMENT_PREFIX)
        && let Some((location, language, vary)) = policy.destination(path, &headers)
    {
        return redirect_response(StatusCode::MOVED_PERMANENTLY, location, language, vary);
    }
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", "@zulip_django_deployment_redirect")],
    )
        .into_response()
}

pub(super) async fn redirect(Path(id): Path<String>, uri: Uri, headers: HeaderMap) -> Response {
    if uri.path().strip_prefix("/doc-permalinks/") == Some(id.as_str())
        && anonymous(&headers)
        && let Some(&location) = DESTINATIONS.get(id.as_str())
    {
        return redirect_response(
            StatusCode::FOUND,
            location,
            Locales::for_request(&headers),
            "Accept-Language",
        );
    }

    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", "@zulip_django_doc_permalink")],
    )
        .into_response()
}

async fn legacy_redirect(location: String, headers: HeaderMap) -> Response {
    if anonymous(&headers) {
        return redirect_response(
            StatusCode::MOVED_PERMANENTLY,
            &location,
            Locales::for_request(&headers),
            "Accept-Language, Cookie",
        );
    }
    legacy_fallback()
}

async fn integration_redirect(uri: Uri, headers: HeaderMap) -> Response {
    let Some(name) = uri
        .path()
        .strip_prefix('/')
        .and_then(integration_article_name)
    else {
        return legacy_fallback();
    };
    redirect_with_query(format!("/integrations/{name}"), uri, headers).await
}

fn integration_article_name(path: &str) -> Option<&str> {
    let name = path.strip_prefix("integrations/doc/")?;
    let name = name.strip_suffix('/').unwrap_or(name);
    (!name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte)))
    .then_some(name)
}

async fn localized_integration_redirect(uri: Uri, headers: HeaderMap) -> Response {
    if !anonymous(&headers)
        || headers.contains_key(header::TRANSFER_ENCODING)
        || headers
            .get(header::CONTENT_LENGTH)
            .is_some_and(|value| value != "0")
    {
        return legacy_fallback();
    }
    if let Some((language, path)) = uri
        .path()
        .strip_prefix('/')
        .and_then(|path| path.split_once('/'))
        && Locales::supported_language(language) == Some(language)
        && let Some(location) = localized_integration_destination(path)
        && let Some(location) = location_with_raw_query(location, &uri)
    {
        return redirect_response(StatusCode::MOVED_PERMANENTLY, &location, language, "Cookie");
    }
    legacy_fallback()
}

fn localized_integration_destination(path: &str) -> Option<String> {
    if let Some(name) = integration_article_name(path) {
        return Some(format!("/integrations/{name}"));
    }
    let category = path.strip_prefix("integrations/")?;
    LEGACY_REDIRECTS
        .integration_categories
        .iter()
        .any(|slug| slug == category)
        .then(|| format!("/integrations/category/{category}"))
}

async fn redirect_with_query(location: String, uri: Uri, headers: HeaderMap) -> Response {
    match location_with_raw_query(location, &uri) {
        Some(location) => legacy_redirect(location, headers).await,
        None => legacy_fallback(),
    }
}

fn location_with_raw_query(mut location: String, uri: &Uri) -> Option<String> {
    if let Some(query) = uri.query().filter(|query| !query.is_empty()) {
        // Django preserves the raw query and URI-encodes other characters.
        if !query
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-._~/#%[]=:;$&()+,!?*@'".contains(&byte))
        {
            return None;
        }
        location.push('?');
        location.push_str(query);
    }
    Some(location)
}

fn legacy_fallback() -> Response {
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", "@zulip_django_documentation_redirect")],
    )
        .into_response()
}

fn anonymous(headers: &HeaderMap) -> bool {
    !headers.contains_key(header::COOKIE) && !headers.contains_key(header::AUTHORIZATION)
}

fn redirect_response(status: StatusCode, location: &str, language: &str, vary: &str) -> Response {
    (
        status,
        [
            (header::LOCATION, location),
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CONTENT_LANGUAGE, language),
            (header::VARY, vary),
        ],
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deployment_redirect_languages_require_an_explicit_corporate_configuration() {
        let host = Some("https://zulip.testserver");
        assert!(deployment_redirect_router(host, Some("corporate"), Some("fr,pt-br")).is_ok());
        assert!(deployment_redirect_router(host, Some("corporate"), Some("fr,PT-BR")).is_err());
        assert!(deployment_redirect_router(host, Some("self-hosted"), Some("fr")).is_err());
    }

    #[test]
    fn localized_deployment_redirects_keep_the_fixed_destination() {
        let policy = DeploymentRedirect {
            host: HeaderValue::from_static("zulip.testserver"),
            destinations: &LEGACY_REDIRECTS.corporate_landing,
            languages: HashSet::from(["fr", "pt-br"]),
        };
        let mut headers = HeaderMap::new();
        headers.insert(header::ACCEPT_LANGUAGE, HeaderValue::from_static("fa"));
        assert_eq!(
            policy.destination("/pt-br/try-zulip/", &headers),
            Some((
                "https://chat.zulip.org/?show_try_zulip_modal",
                "pt-br",
                "Cookie"
            ))
        );
        assert!(policy.destination("/fa/try-zulip/", &headers).is_none());
        assert!(policy.destination("/fr/apps/", &headers).is_none());
        assert!(policy.destination("/%66r/new-user/", &headers).is_none());
    }

    #[tokio::test]
    async fn deployment_modes_select_their_own_redirects() {
        let host = HeaderValue::from_static("zulip.testserver");
        for (destinations, path, expected) in [
            (
                &LEGACY_REDIRECTS.corporate_landing,
                "/try-zulip/?source=legacy",
                Some("https://chat.zulip.org/?show_try_zulip_modal"),
            ),
            (&LEGACY_REDIRECTS.corporate_landing, "/apps/", None),
            (
                &LEGACY_REDIRECTS.self_hosted_landing,
                "/apps/?source=legacy",
                Some("https://zulip.com/apps/"),
            ),
            (&LEGACY_REDIRECTS.self_hosted_landing, "/new-user/", None),
            (&LEGACY_REDIRECTS.corporate_landing, "/%6eew-user/", None),
        ] {
            let mut headers = HeaderMap::new();
            headers.insert(header::HOST, host.clone());
            let uri = format!("{DEPLOYMENT_PREFIX}{path}").parse().unwrap();
            let response = deployment_redirect(
                State(Some(Arc::new(DeploymentRedirect {
                    host: host.clone(),
                    destinations,
                    languages: HashSet::new(),
                }))),
                Method::HEAD,
                uri,
                headers,
            )
            .await;
            if let Some(expected) = expected {
                assert_eq!(response.status(), StatusCode::MOVED_PERMANENTLY);
                assert_eq!(response.headers()[header::LOCATION], expected);
            } else {
                assert_eq!(response.status(), StatusCode::NOT_IMPLEMENTED);
                assert_eq!(
                    response.headers()["x-accel-redirect"],
                    "@zulip_django_deployment_redirect"
                );
            }
        }
    }

    #[tokio::test]
    async fn literal_public_permalink_redirects_with_the_requested_language() {
        let mut headers = HeaderMap::new();
        headers.insert(header::ACCEPT_LANGUAGE, "fa".parse().unwrap());
        let response = redirect(
            Path("usage-statistics".to_owned()),
            "/doc-permalinks/usage-statistics?from=test"
                .parse()
                .unwrap(),
            headers,
        )
        .await;
        assert_eq!(response.status(), StatusCode::FOUND);
        assert_eq!(
            response.headers()[header::LOCATION],
            "https://zulip.readthedocs.io/en/stable/production/mobile-push-notifications.html#uploading-usage-statistics"
        );
        assert_eq!(response.headers()[header::CONTENT_LANGUAGE], "fa");
        assert_eq!(response.headers()[header::VARY], "Accept-Language");
        assert!(
            axum::body::to_bytes(response.into_body(), 0)
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn unknown_encoded_and_session_requests_fall_back_to_django() {
        for (id, path, cookie) in [
            ("missing", "/doc-permalinks/missing", false),
            (
                "usage-statistics",
                "/doc-permalinks/%75sage-statistics",
                false,
            ),
            ("usage-statistics", "/doc-permalinks/usage-statistics", true),
        ] {
            let mut headers = HeaderMap::new();
            if cookie {
                headers.insert(header::COOKIE, "django_language=fr".parse().unwrap());
            }
            let response = redirect(Path(id.to_owned()), path.parse().unwrap(), headers).await;
            assert_eq!(response.status(), StatusCode::NOT_IMPLEMENTED);
            assert_eq!(
                response.headers()["x-accel-redirect"],
                "@zulip_django_doc_permalink"
            );
        }
    }

    #[test]
    fn legacy_routes_can_share_the_listener_with_public_articles() {
        let _router = Router::new()
            .route("/api/{article}", get(|| async { StatusCode::OK }))
            .route("/integrations/{article}", get(|| async { StatusCode::OK }))
            .nest(LEGACY_PREFIX, legacy_router());
    }

    #[tokio::test]
    async fn integration_article_redirects_preserve_the_raw_query() {
        for (path, target) in [
            (
                "/integrations/doc/asana?x=a%20b&x=%2F",
                "/integrations/asana?x=a%20b&x=%2F",
            ),
            ("/integrations/doc/asana/", "/integrations/asana"),
            ("/integrations/doc/asana?", "/integrations/asana"),
        ] {
            let response = integration_redirect(path.parse().unwrap(), HeaderMap::new()).await;
            assert_eq!(response.status(), StatusCode::MOVED_PERMANENTLY);
            assert_eq!(response.headers()[header::LOCATION], target);
            assert_eq!(response.headers()[header::VARY], "Accept-Language, Cookie");
        }
        for (path, cookie) in [
            ("/integrations/doc/asana", true),
            ("/integrations/doc/%61sana", false),
            ("/integrations/doc/asana?query={x}", false),
        ] {
            let mut headers = HeaderMap::new();
            if cookie {
                headers.insert(header::COOKIE, "django_language=fr".parse().unwrap());
            }
            let response = integration_redirect(path.parse().unwrap(), headers).await;
            assert_eq!(response.status(), StatusCode::NOT_IMPLEMENTED);
            assert_eq!(
                response.headers()["x-accel-redirect"],
                "@zulip_django_documentation_redirect"
            );
        }
    }
}
