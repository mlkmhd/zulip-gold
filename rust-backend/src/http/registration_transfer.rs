use std::{error::Error, path::Path, sync::Arc, time::Duration};

use axum::{
    Router,
    extract::{Path as RoutePath, State},
    http::{HeaderMap, HeaderValue, StatusCode, Uri, header},
    response::{IntoResponse, Response},
    routing::get,
};
use ctutils::CtEq;
use redis::aio::{ConnectionManager, ConnectionManagerConfig};
use serde::{Deserialize, Serialize};

use super::{locale::Locales, video_call_create::origin};

const PREFIX: &str = "/api/v1/zulip-services/verify/";
const PATH: &str = "/api/v1/zulip-services/verify/{token}/";
const KEY: &str = "self_hosting_domain_transfer_challenge_verify";

struct TransferVerification {
    host: HeaderValue,
    redis: ConnectionManager,
    key: String,
    locales: Locales,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Challenge {
    access_token: String,
    verification_secret: String,
}

#[derive(Serialize)]
struct Verified<'a> {
    result: &'static str,
    msg: &'static str,
    verification_secret: &'a str,
}

#[derive(Serialize)]
struct NotPrepared<'a> {
    result: &'static str,
    msg: &'a str,
    code: &'static str,
}

pub async fn router(
    canonical_origin: &str,
    redis_url: &str,
    redis_key_prefix: &str,
    locale_dir: &Path,
) -> Result<Router, Box<dyn Error>> {
    let Some(host) = canonical_origin.strip_prefix("https://") else {
        return Err("Registration transfer verification requires an HTTPS origin".into());
    };
    if origin(canonical_origin).as_deref() != Some(canonical_origin) {
        return Err("Registration transfer verification requires a canonical origin".into());
    }
    let client = redis::Client::open(redis_url)?;
    if client.get_connection_info().redis_settings().db() != 0 {
        return Err("Registration transfer verification uses Django's Redis database 0".into());
    }
    let config = ConnectionManagerConfig::new()
        .set_number_of_retries(1)
        .set_connection_timeout(Some(Duration::from_secs(5)))
        .set_response_timeout(Some(Duration::from_secs(5)));
    let state = TransferVerification {
        host: HeaderValue::from_str(host)?,
        redis: ConnectionManager::new_with_config(client, config).await?,
        key: format!("{redis_key_prefix}{KEY}"),
        locales: Locales::load(locale_dir)?,
    };
    Ok(Router::new()
        .route(PATH, get(verify).fallback(|| async { fallback() }))
        .with_state(Arc::new(state)))
}

async fn verify(
    State(state): State<Arc<TransferVerification>>,
    RoutePath(token): RoutePath<String>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    if token.is_empty()
        || token.len() > 128
        || !token
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        || uri.path_and_query().map(|value| value.as_str())
            != Some(format!("{PREFIX}{token}/").as_str())
        || headers.get(header::HOST) != Some(&state.host)
        || headers.get_all(header::HOST).iter().nth(1).is_some()
        || [
            header::AUTHORIZATION,
            header::COOKIE,
            header::TRANSFER_ENCODING,
        ]
        .iter()
        .any(|name| headers.contains_key(name))
        || headers
            .get(header::CONTENT_LENGTH)
            .is_some_and(|value| value != "0")
    {
        return fallback();
    }
    let mut redis = state.redis.clone();
    let Ok(data) = redis::cmd("GET")
        .arg(&state.key)
        .query_async::<Option<Vec<u8>>>(&mut redis)
        .await
    else {
        return fallback();
    };
    let language = Locales::for_request(&headers);
    if let Some(data) = data {
        let Ok(challenge) = serde_json::from_slice::<Challenge>(&data) else {
            return fallback();
        };
        if bool::from(token.as_bytes().ct_eq(challenge.access_token.as_bytes())) {
            return reply(
                StatusCode::OK,
                language,
                &Verified {
                    result: "success",
                    msg: "",
                    verification_secret: &challenge.verification_secret,
                },
            );
        }
    }
    reply(
        StatusCode::BAD_REQUEST,
        language,
        &NotPrepared {
            result: "error",
            msg: state
                .locales
                .gettext(language, "Verification secret not prepared"),
            code: "REMOTE_SERVER_VERIFICATION_SECRET_NOT_PREPARED",
        },
    )
}

fn reply(status: StatusCode, language: &'static str, data: &impl Serialize) -> Response {
    let mut body = serde_json::to_vec(data).expect("transfer responses serialize in memory");
    body.push(b'\n');
    (
        status,
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::CONTENT_LANGUAGE, language),
            (header::VARY, "Accept-Language, Cookie"),
        ],
        body,
    )
        .into_response()
}

fn fallback() -> Response {
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", "@zulip_django_registration_transfer")],
    )
        .into_response()
}
