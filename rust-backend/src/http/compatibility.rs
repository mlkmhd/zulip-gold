use super::{locale::Locales, user_agent};
use crate::global_compatibility::rejects_client;
use axum::{
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};

pub(super) async fn get(State(locales): State<Locales>, headers: HeaderMap) -> Response {
    let language = Locales::for_request(&headers);
    let response = match headers.get(header::USER_AGENT) {
        None => error(locales.gettext(language, "User-Agent header missing from request")),
        Some(value) => {
            let user_agent = user_agent::decode(value);
            let Some(parts) = user_agent::parse(&user_agent) else {
                return StatusCode::INTERNAL_SERVER_ERROR.into_response();
            };
            match rejects_client(
                &user_agent,
                &parts["name"],
                parts.name("version").map(|version| version.as_str()),
            ) {
                Some(true) => error("Client is too old"),
                Some(false) => success(),
                None => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
            }
        }
    };
    (
        response.0,
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::CONTENT_LANGUAGE, language),
            (header::VARY, "Accept-Language, Cookie"),
        ],
        response.1,
    )
        .into_response()
}

fn error(message: &str) -> (StatusCode, String) {
    let message = serde_json::to_string(message).expect("strings can serialize to JSON");
    (
        StatusCode::BAD_REQUEST,
        format!("{{\"result\":\"error\",\"msg\":{message},\"code\":\"BAD_REQUEST\"}}\n"),
    )
}

fn success() -> (StatusCode, String) {
    (
        StatusCode::OK,
        "{\"result\":\"success\",\"msg\":\"\"}\n".to_owned(),
    )
}
