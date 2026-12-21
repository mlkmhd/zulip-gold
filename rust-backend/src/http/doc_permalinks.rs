use std::{collections::HashMap, sync::LazyLock};

use axum::{
    extract::Path,
    http::{HeaderMap, StatusCode, Uri, header},
    response::{IntoResponse, Response},
};

use super::locale::Locales;

pub(super) const PATH: &str = "/doc-permalinks/{doc_id}";

static DESTINATIONS: LazyLock<HashMap<&str, &str>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../../zerver/lib/doc_permalinks.json"))
        .expect("valid documentation permalinks")
});

pub(super) async fn redirect(Path(id): Path<String>, uri: Uri, headers: HeaderMap) -> Response {
    if uri.path().strip_prefix("/doc-permalinks/") == Some(id.as_str())
        && !headers.contains_key(header::COOKIE)
        && !headers.contains_key(header::AUTHORIZATION)
        && let Some(&location) = DESTINATIONS.get(id.as_str())
    {
        return (
            StatusCode::FOUND,
            [
                (header::LOCATION, location),
                (header::CONTENT_TYPE, "text/html; charset=utf-8"),
                (header::CONTENT_LANGUAGE, Locales::for_request(&headers)),
                (header::VARY, "Accept-Language"),
            ],
        )
            .into_response();
    }

    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", "@zulip_django_doc_permalink")],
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
}
