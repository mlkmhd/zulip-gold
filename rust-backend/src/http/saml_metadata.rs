use std::{collections::HashMap, error::Error, sync::Arc};

use axum::{
    Router,
    body::Bytes,
    extract::State,
    http::{HeaderMap, HeaderValue, StatusCode, Uri, header},
    response::{IntoResponse, Response},
    routing::get,
};

use super::{
    locale::Locales, public_settings::SamlMetadataPolicy, remote_sso_start::ordinary_browser,
    video_call_create::origin,
};

const PATH: &str = "/saml/metadata.xml";

struct Metadata {
    default_language: HeaderValue,
    xml: Bytes,
}

pub(super) fn router(entries: Vec<SamlMetadataPolicy>) -> Result<Router, Box<dyn Error>> {
    if entries.is_empty() {
        return Err("The SAML metadata policy must include an HTTPS authentication host".into());
    }
    let mut metadata = HashMap::new();
    for entry in entries {
        let Some(host) = entry.origin.strip_prefix("https://") else {
            return Err("SAML metadata requires an HTTPS origin".into());
        };
        if origin(&entry.origin).as_ref() != Some(&entry.origin)
            || entry.xml.is_empty()
            || entry.xml.len() > 64 * 1024
        {
            return Err("Invalid SAML metadata origin or document".into());
        }
        if metadata
            .insert(
                HeaderValue::from_str(host)?,
                Metadata {
                    default_language: HeaderValue::from_str(&entry.default_language)?,
                    xml: Bytes::from(entry.xml),
                },
            )
            .is_some()
        {
            return Err("Duplicate SAML metadata host".into());
        }
    }
    Ok(Router::new()
        .route(PATH, get(serve).fallback(fallback))
        .with_state(Arc::new(metadata)))
}

async fn serve(
    State(metadata): State<Arc<HashMap<HeaderValue, Metadata>>>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    if uri.path_and_query().map(|value| value.as_str()) != Some(PATH)
        || !ordinary_browser(&headers)
        || headers.get_all(header::HOST).iter().nth(1).is_some()
        || headers.contains_key(header::RANGE)
    {
        return fallback().await;
    }
    let Some(metadata) = headers
        .get(header::HOST)
        .and_then(|host| metadata.get(host))
    else {
        return fallback().await;
    };
    let language = if headers.contains_key(header::ACCEPT_LANGUAGE) {
        HeaderValue::from_static(Locales::for_request(&headers))
    } else {
        metadata.default_language.clone()
    };
    (
        [
            (header::CONTENT_TYPE, HeaderValue::from_static("text/xml")),
            (
                header::VARY,
                HeaderValue::from_static("Accept-Language, Cookie"),
            ),
            (header::CONTENT_LANGUAGE, language),
        ],
        metadata.xml.clone(),
    )
        .into_response()
}

async fn fallback() -> Response {
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", "@zulip_django_saml_metadata")],
    )
        .into_response()
}
