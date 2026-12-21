use std::{collections::HashMap, sync::LazyLock};

use axum::{
    extract::Path,
    http::{HeaderMap, StatusCode, Uri, header},
    response::{IntoResponse, Response},
};

use super::locale::Locales;

pub(super) const PATH: &str = "/doc-permalinks/{doc_id}";
pub(super) const LEGACY_PATHS: [&str; 3] = ["/api/{article}", "/privacy/", "/terms/"];

static DESTINATIONS: LazyLock<HashMap<&str, &str>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../../zerver/lib/doc_permalinks.json"))
        .expect("valid documentation permalinks")
});

static LEGACY_DESTINATIONS: LazyLock<HashMap<&str, &str>> = LazyLock::new(|| {
    let mut groups: HashMap<&str, HashMap<&str, &str>> = serde_json::from_str(include_str!(
        "../../../zerver/lib/documentation_redirects.json"
    ))
    .expect("valid documentation redirects");
    let mut destinations = HashMap::new();
    // Django resolves API redirects before policies and help center redirects.
    for group in ["help", "policies", "api"] {
        destinations.extend(groups.remove(group).expect("known redirect category"));
    }
    destinations
});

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

pub(super) async fn legacy_redirect(uri: Uri, headers: HeaderMap) -> Response {
    if anonymous(&headers)
        && let Some(&location) = LEGACY_DESTINATIONS.get(uri.path())
    {
        return redirect_response(
            StatusCode::MOVED_PERMANENTLY,
            location,
            &headers,
            "Accept-Language, Cookie",
        );
    }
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

    #[tokio::test]
    async fn legacy_routes_serve_existing_permanent_redirects() {
        for (path, target) in [
            ("/api/delete-stream?x=3", "/api/archive-stream"),
            ("/api/deploying-bots", "/help/deploying-bots"),
            ("/privacy/", "/policies/privacy"),
        ] {
            let response = legacy_redirect(path.parse().unwrap(), HeaderMap::new()).await;
            assert_eq!(response.status(), StatusCode::MOVED_PERMANENTLY);
            assert_eq!(response.headers()[header::LOCATION], target);
            assert_eq!(response.headers()[header::VARY], "Accept-Language, Cookie");
        }
        for (path, cookie) in [
            ("/api/delete-stream", true),
            ("/api/%64elete-stream", false),
            ("/api/send-message", false),
        ] {
            let mut headers = HeaderMap::new();
            if cookie {
                headers.insert(header::COOKIE, "django_language=fr".parse().unwrap());
            }
            let response = legacy_redirect(path.parse().unwrap(), headers).await;
            assert_eq!(response.status(), StatusCode::NOT_IMPLEMENTED);
            assert_eq!(
                response.headers()["x-accel-redirect"],
                "@zulip_django_documentation_redirect"
            );
        }
    }
}
