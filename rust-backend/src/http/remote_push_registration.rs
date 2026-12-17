use std::{collections::HashMap, error::Error, net::SocketAddr, path::Path, sync::Arc};

use axum::{
    Router,
    extract::{ConnectInfo, DefaultBodyLimit, Extension, Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header, uri::Authority},
    response::{IntoResponse, Response},
    routing::post,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use crypto_box::SecretKey;
use ctutils::CtEq;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tokio_postgres::{Error as DatabaseError, Transaction};

use super::{
    ClientIpSource, RateLimitConfig,
    activity::{client_name, resolve_client},
    database::Database,
    form::{FORM_BODY_LIMIT, Form},
    locale::Locales,
    rate_limit::{RateLimit, RateLimiter},
    user_reads::{NEVER_CACHE, ignored_parameters},
};

const PATH: &str = "/api/v1/remotes/push/e2ee/register";
const FIELDS: &[&str] = &[
    "realm_uuid",
    "token_id",
    "encrypted_push_registration",
    "bouncer_public_key",
    "client",
];
const LIVENESS: i64 = 24 * 60 * 60;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    bouncer_enabled: bool,
    rate_limiting_enabled: bool,
    external_host: String,
    keys: HashMap<String, String>,
    redis_url: String,
    redis_prefix: String,
    rate_limits: Vec<(u64, u64)>,
    debug_rate_limiting: bool,
}

struct Listener {
    host: String,
    keys: HashMap<String, SecretKey>,
    database: Database,
    limiter: RateLimiter,
    locales: Locales,
}

pub async fn router(
    dsn: &str,
    config_path: &Path,
    locale_dir: &Path,
) -> Result<Router, Box<dyn Error>> {
    let config: Config = serde_json::from_slice(&std::fs::read(config_path)?)?;
    if !config.bouncer_enabled || !config.rate_limiting_enabled {
        return Err("Remote device registration requires an enabled, rate-limited bouncer".into());
    }
    let host = config
        .external_host
        .parse::<Authority>()?
        .host()
        .to_ascii_lowercase();
    let keys = config
        .keys
        .into_iter()
        .map(|(public, secret)| {
            let bytes: [u8; 32] = STANDARD
                .decode(secret)?
                .try_into()
                .map_err(|_| "Invalid bouncer private key length")?;
            let secret = SecretKey::from(bytes);
            if public != STANDARD.encode(secret.public_key().as_bytes()) {
                return Err("Bouncer key pair does not match".into());
            }
            Ok((public, secret))
        })
        .collect::<Result<HashMap<_, _>, Box<dyn Error>>>()?;
    if keys.is_empty() {
        return Err("Bouncer registration requires at least one key pair".into());
    }
    let limiter = RateLimiter::connect(RateLimitConfig {
        url: &config.redis_url,
        key_prefix: &config.redis_prefix,
        rules: &serde_json::to_string(&config.rate_limits)?,
        client_ip_source: ClientIpSource::Proxy,
        debug_rate_limiting: config.debug_rate_limiting,
    })
    .await?;
    let listener = Arc::new(Listener {
        host,
        keys,
        database: Database::connect(dsn, false).await?,
        limiter,
        locales: Locales::load(locale_dir)?,
    });
    Ok(Router::new()
        .route(
            PATH,
            post(register).layer(DefaultBodyLimit::max(FORM_BODY_LIMIT)),
        )
        .with_state(listener))
}

#[derive(Deserialize)]
struct Registration {
    token: String,
    token_kind: String,
    ios_app_id: Option<String>,
    timestamp: i64,
}

impl Registration {
    fn open(form: &Form, keys: &HashMap<String, SecretKey>) -> Option<(Self, i64)> {
        let key = keys.get(form.value("bouncer_public_key")?)?;
        let encrypted = STANDARD
            .decode(form.value("encrypted_push_registration")?)
            .ok()?;
        if encrypted.len() > 32_768 {
            return None;
        }
        let decoded = key.unseal(&encrypted).ok()?;
        let input: Self = serde_json::from_slice(&decoded).ok()?;
        if input.token.is_empty()
            || input.token.contains('\0')
            || input.token.chars().count() > 4096
        {
            return None;
        }
        match (input.token_kind.as_str(), input.ios_app_id.as_deref()) {
            ("fcm", None) => (),
            ("apns", Some(id))
                if !id.is_empty()
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
                    && input.token.len().is_multiple_of(2)
                    && input.token.bytes().all(|b| b.is_ascii_hexdigit()) =>
            {
                ()
            }
            _ => return None,
        }
        let hash = Sha256::digest(input.token.as_bytes());
        let token_bytes = hash[..8].try_into().expect("eight token digest bytes");
        if form.value("token_id")? != STANDARD.encode(token_bytes) {
            return None;
        }
        Some((input, i64::from_be_bytes(token_bytes)))
    }
}

fn canonical_uuid(value: &str) -> Option<String> {
    (value.len() == 36
        && value.bytes().enumerate().all(|(i, ch)| match i {
            8 | 13 | 18 | 23 => ch == b'-',
            _ => ch.is_ascii_hexdigit(),
        }))
    .then(|| value.to_ascii_lowercase())
}

fn credentials(headers: &HeaderMap) -> Option<(String, String)> {
    let mut values = headers.get_all(header::AUTHORIZATION).iter();
    let mut parts = values.next()?.to_str().ok()?.split_whitespace();
    let scheme = parts.next()?;
    let encoded = parts.next()?;
    if !scheme.eq_ignore_ascii_case("Basic") || parts.next().is_some() || values.next().is_some() {
        return None;
    }
    let bytes = STANDARD.decode(encoded).ok()?;
    let (role, key) = std::str::from_utf8(&bytes).ok()?.split_once(':')?;
    if key.is_empty() || key.contains(':') {
        return None;
    }
    Some((canonical_uuid(role)?, key.to_owned()))
}

fn fallback() -> Response {
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", "@zulip_django_remote_push_registration")],
    )
        .into_response()
}

fn service_unavailable(language: &str) -> Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::CONTENT_LANGUAGE, language),
        ],
        "{\"result\":\"error\",\"msg\":\"Service unavailable\",\"code\":\"SERVICE_UNAVAILABLE\"}\n",
    )
        .into_response()
}

async fn save(
    tx: Transaction<'_>,
    server: i64,
    remote_realm: i64,
    token_id: i64,
    input: Registration,
) -> Result<(), DatabaseError> {
    tx.execute(
        "UPDATE zulip.zilencer_remotezulipserver
         SET last_request_datetime=clock_timestamp() WHERE id=$1",
        &[&server],
    )
    .await?;
    tx.execute(
        "UPDATE zulip.zilencer_remoterealm
         SET last_request_datetime=clock_timestamp() WHERE id=$1",
        &[&remote_realm],
    )
    .await?;
    // Holding the remote realm row locks concurrent Rust registrations. The
    // pre-existing Django unique constraint treats null columns as distinct.
    tx.execute(
        "INSERT INTO zulip.zilencer_remotepushdevice
             (realm_id, remote_realm_id, token, token_id, token_kind, ios_app_id)
         SELECT NULL,$1,$2,$3,$4,$5 WHERE NOT EXISTS (
             SELECT 1 FROM zulip.zilencer_remotepushdevice
             WHERE remote_realm_id=$1 AND realm_id IS NULL AND token_id=$3
         )",
        &[
            &remote_realm,
            &input.token,
            &token_id,
            &input.token_kind,
            &input.ios_app_id,
        ],
    )
    .await?;
    tx.commit().await
}

fn limited(languages: &Locales, language: &str, seconds: f64, limit: &RateLimit) -> Response {
    let msg = languages.gettext(
        language,
        "API usage exceeded rate limit; see https://zulip.com/api/http-headers#rate-limiting-response-headers",
    );
    let mut body = serde_json::json!({
        "result": "error", "msg": msg, "code": "RATE_LIMIT_HIT", "retry-after": seconds,
    })
    .to_string();
    body.push('\n');
    let retry = HeaderValue::try_from(format!("{seconds:?}")).expect("numeric retry delay");
    let mut response = (
        StatusCode::TOO_MANY_REQUESTS,
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            ),
            (
                header::CONTENT_LANGUAGE,
                HeaderValue::from_str(language).expect("language tag"),
            ),
            (header::VARY, HeaderValue::from_static("Accept-Language")),
            (header::RETRY_AFTER, retry),
        ],
        body,
    )
        .into_response();
    limit.set_headers(response.headers_mut());
    response
}

async fn register(
    State(state): State<Arc<Listener>>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    let headers = request.headers().clone();
    let uri = request.uri().clone();
    let Some(host) = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<Authority>().ok())
    else {
        return fallback();
    };
    if !host.host().eq_ignore_ascii_case(&state.host)
        || headers.get_all(header::HOST).iter().count() != 1
    {
        return fallback();
    }
    let Some((uuid, key)) = credentials(&headers) else {
        return fallback();
    };
    let Ok(form) = Form::parse(request).await else {
        return fallback();
    };
    if form.post_value("method").is_some() {
        return fallback();
    }
    let Some(realm) = form.value("realm_uuid").and_then(canonical_uuid) else {
        return fallback();
    };
    let Ok(mut writer) = state.database.writer().await else {
        return fallback();
    };
    let Ok(tx) = writer.transaction().await else {
        return fallback();
    };
    let Ok(Some(row)) = tx
        .query_opt(
            "SELECT s.id, s.api_key, r.id, trunc(extract(epoch FROM clock_timestamp()))::bigint
         FROM zulip.zilencer_remotezulipserver s
         JOIN zulip.zilencer_remoterealm r ON r.server_id=s.id
         WHERE s.uuid=CAST($1 AS text)::uuid AND NOT s.deactivated
             AND r.uuid=CAST($2 AS text)::uuid
         FOR NO KEY UPDATE OF s,r",
            &[&uuid, &realm],
        )
        .await
    else {
        return fallback();
    };
    let (Ok(server), Ok(expected), Ok(remote_realm), Ok(now)) = (
        row.try_get::<_, i64>(0),
        row.try_get::<_, &str>(1),
        row.try_get::<_, i64>(2),
        row.try_get::<_, i64>(3),
    ) else {
        return fallback();
    };
    if !bool::from(expected.as_bytes().ct_eq(key.as_bytes())) {
        return fallback();
    }
    let Some((input, token_id)) = Registration::open(&form, &state.keys) else {
        return fallback();
    };
    if now.saturating_sub(input.timestamp) > LIVENESS {
        return fallback();
    }
    let client = client_name(form.value("client"), uri.query(), &headers);
    let language = Locales::for_request(&headers);
    let peer = peer.map(|Extension(ConnectInfo(peer))| peer.ip());
    let Ok(db) = state.database.client().await else {
        return fallback();
    };
    if resolve_client(&db, &client).await.is_err() {
        return service_unavailable(language);
    }
    let limit = if state
        .limiter
        .exempts_internal_client(&client, peer, &headers)
    {
        None
    } else {
        let Ok(limit) = state.limiter.check_remote_server(&uuid).await else {
            return service_unavailable(language);
        };
        if let Some(seconds) = limit.retry_after {
            return limited(&state.locales, language, seconds, &limit);
        }
        Some(limit)
    };
    if save(tx, server, remote_realm, token_id, input)
        .await
        .is_err()
    {
        // Do not retry an operation whose rate-limit update or commit may have succeeded.
        return service_unavailable(language);
    }
    let extra = ignored_parameters(&form, FIELDS);
    let mut response = (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::CONTENT_LANGUAGE, language),
            (header::CACHE_CONTROL, NEVER_CACHE),
            (header::VARY, "Accept-Language"),
            (
                header::EXPIRES,
                &httpdate::fmt_http_date(std::time::SystemTime::now()),
            ),
        ],
        format!("{{\"result\":\"success\",\"msg\":\"\"{extra}}}\n"),
    )
        .into_response();
    if let Some(limit) = limit {
        limit.set_headers(response.headers_mut());
    }
    response
}
