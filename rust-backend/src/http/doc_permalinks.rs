use std::{collections::HashMap, sync::LazyLock};

use axum::{
    Router,
    extract::Path,
    http::{HeaderMap, StatusCode, Uri, header},
    response::{IntoResponse, Response},
    routing::get,
};
use serde::Deserialize;

use super::locale::Locales;

pub(super) const PATH: &str = "/doc-permalinks/{doc_id}";
pub(super) const LEGACY_PREFIX: &str = "/_zulip_rust/documentation-redirect";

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

pub(super) async fn redirect(Path(id): Path<String>, uri: Uri, headers: HeaderMap) -> Response {
    if uri.path().strip_prefix("/doc-permalinks/") == Some(id.as_str())
        && anonymous(&headers)
        && let Some(&location) = DESTINATIONS.get(id.as_str())
    {
        return redirect_response(StatusCode::FOUND, location, &headers, "Accept-Language");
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
            &headers,
            "Accept-Language, Cookie",
        );
    }
    legacy_fallback()
}

async fn integration_redirect(uri: Uri, headers: HeaderMap) -> Response {
    let path = uri.path().trim_end_matches('/');
    let Some(name) = path.strip_prefix("/integrations/doc/") else {
        return legacy_fallback();
    };
    if name.is_empty()
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte))
    {
        return legacy_fallback();
    }
    redirect_with_query(format!("/integrations/{name}"), uri, headers).await
}

async fn redirect_with_query(mut location: String, uri: Uri, headers: HeaderMap) -> Response {
    if let Some(query) = uri.query().filter(|query| !query.is_empty()) {
        // Django preserves the raw query and URI-encodes other characters.
        if !query
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-._~/#%[]=:;$&()+,!?*@'".contains(&byte))
        {
            return legacy_fallback();
        }
        location.push('?');
        location.push_str(query);
    }
    legacy_redirect(location, headers).await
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

fn redirect_response(
    status: StatusCode,
    location: &str,
    headers: &HeaderMap,
    vary: &str,
) -> Response {
    (
        status,
        [
            (header::LOCATION, location),
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CONTENT_LANGUAGE, Locales::for_request(headers)),
            (header::VARY, vary),
        ],
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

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
