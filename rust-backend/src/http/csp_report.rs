use std::error::Error;

use axum::{
    Router,
    body::to_bytes,
    extract::{Request, State},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::post,
};
use serde::Deserialize;
use unicode_properties::{GeneralCategoryGroup, UnicodeGeneralCategory};

use super::{locale::Locales, video_call_create::origin};

const PATH: &str = "/report/csp_violations";
const MAX_BODY_BYTES: usize = 16 * 1024;
const MAX_FIELD_LENGTH: usize = 200;

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
struct Report {
    document_uri: String,
    blocked_uri: String,
    original_policy: String,
    violated_directive: String,
    effective_directive: String,
    disposition: String,
    referrer: String,
    status_code: String,
    script_sample: String,
}

impl Report {
    fn log_line(&self) -> String {
        format!(
            "CSP violation in document('{}'). blocked URI('{}'), original policy('{}'), \
             violated directive('{}'), effective directive('{}'), disposition('{}'), \
             referrer('{}'), status code('{}'), script sample('{}')",
            sanitize(&self.document_uri),
            sanitize(&self.blocked_uri),
            sanitize(&self.original_policy),
            sanitize(&self.violated_directive),
            sanitize(&self.effective_directive),
            sanitize(&self.disposition),
            sanitize(&self.referrer),
            sanitize(&self.status_code),
            sanitize(&self.script_sample),
        )
    }
}

pub fn router(canonical_origin: &str) -> Result<Router, Box<dyn Error>> {
    let Some(host) = canonical_origin.strip_prefix("https://") else {
        return Err("CSP reports require an HTTPS origin".into());
    };
    if origin(canonical_origin).as_deref() != Some(canonical_origin) {
        return Err("CSP reports require a canonical origin".into());
    }
    Ok(Router::new()
        .route(PATH, post(receive).fallback(|| async { fallback() }))
        .with_state(HeaderValue::from_str(host)?))
}

async fn receive(State(host): State<HeaderValue>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let headers = parts.headers;
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok());
    if parts.uri.path_and_query().map(|value| value.as_str()) != Some(PATH)
        || headers.get(header::HOST) != Some(&host)
        || [header::HOST, header::CONTENT_TYPE]
            .iter()
            .any(|name| headers.get_all(name).iter().nth(1).is_some())
        || [
            header::AUTHORIZATION,
            header::COOKIE,
            header::TRANSFER_ENCODING,
            header::CONTENT_ENCODING,
        ]
        .iter()
        .any(|name| headers.contains_key(name))
        || !matches!(
            content_type,
            Some(
                "application/csp-report"
                    | "application/json"
                    | "application/json; charset=utf-8"
                    | "text/plain"
            )
        )
    {
        return fallback();
    }
    let Ok(body) = to_bytes(body, MAX_BODY_BYTES).await else {
        return fallback();
    };
    // Django uses an object payload. Serde structs can also deserialize sequences.
    if body.iter().find(|byte| !byte.is_ascii_whitespace()) != Some(&b'{') {
        return fallback();
    }
    let Ok(report) = serde_json::from_slice::<Report>(&body) else {
        return fallback();
    };
    eprintln!("{}", report.log_line());
    (
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::CONTENT_LANGUAGE, Locales::for_request(&headers)),
            (header::VARY, "Accept-Language, Cookie"),
        ],
        "{\"result\":\"success\",\"msg\":\"\"}\n",
    )
        .into_response()
}

fn sanitize(value: &str) -> String {
    let mut chars = value.chars();
    let mut printed: String = chars
        .by_ref()
        .take(MAX_FIELD_LENGTH)
        .map(|character| {
            if character != ' '
                && matches!(
                    character.general_category_group(),
                    GeneralCategoryGroup::Other | GeneralCategoryGroup::Separator
                )
            {
                ' '
            } else {
                character
            }
        })
        .collect();
    if chars.next().is_some() {
        printed.push('…');
    }
    printed
}

fn fallback() -> Response {
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", "@zulip_django_csp_report")],
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_visible_text_and_sanitizes_unprintable_unicode() {
        assert_eq!(sanitize("سلام \u{202e}\u{2028}\u{1b}\u{a0}📦"), "سلام     📦");
        assert_eq!(sanitize(&"ب".repeat(205)), format!("{}…", "ب".repeat(200)));
    }
}
