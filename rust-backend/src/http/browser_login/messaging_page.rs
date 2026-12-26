use axum::{
    http::{HeaderValue, header},
    response::{IntoResponse, Response},
};

use crate::http::user_reads::NEVER_CACHE;

use super::NativeMessaging;

pub(super) const PATH: &str = "/messages/";

pub(super) fn page(
    user_id: i32,
    token: &str,
    messaging: NativeMessaging,
    cookie: Option<HeaderValue>,
) -> Response {
    let html = include_str!("messaging_page/messages.html")
        .replace("{{ csrf_token }}", token)
        .replace("{{ user_id }}", &user_id.to_string())
        .replace(
            "{{ message_edits }}",
            if messaging.edits { "true" } else { "false" },
        )
        .replace(
            "{{ message_deletes }}",
            if messaging.deletes { "true" } else { "false" },
        );
    let mut response = (
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, NEVER_CACHE),
            (header::CONTENT_SECURITY_POLICY, "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'"),
            (header::REFERRER_POLICY, "same-origin"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        html,
    ).into_response();
    if let Some(cookie) = cookie {
        response.headers_mut().append(header::SET_COOKIE, cookie);
    }
    response
}

pub(super) async fn stylesheet() -> impl IntoResponse {
    asset(
        "text/css; charset=utf-8",
        include_str!("messaging_page/messages.css"),
    )
}

pub(super) async fn script() -> impl IntoResponse {
    asset(
        "text/javascript; charset=utf-8",
        include_str!("messaging_page/messages.js"),
    )
}

fn asset(content_type: &'static str, body: &'static str) -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, content_type),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        body,
    )
}
