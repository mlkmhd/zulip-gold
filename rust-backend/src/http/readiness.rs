use std::{error::Error, net::SocketAddr, path::Path, sync::Arc, time::Duration};

use axum::{
    Router,
    extract::State,
    http::{HeaderMap, HeaderValue, StatusCode, Uri, header},
    response::{IntoResponse, Response},
    routing::get,
};
use lapin::{Connection, ConnectionProperties};
use rand::distr::{Alphanumeric, SampleString};
use serde::Serialize;
use tokio::{sync::Semaphore, time::timeout};
use tokio_postgres::Config;

use super::{locale::Locales, video_call_create::origin};
use crate::{memcached, postgres_connection};

const TIMEOUT: Duration = Duration::from_secs(5);
const PATH: &str = "/health";

struct Readiness {
    host: HeaderValue,
    postgres: Config,
    redis: redis::Client,
    rabbitmq_url: Option<String>,
    memcached_address: SocketAddr,
    cache_prefix: String,
    locales: Locales,
    slots: Semaphore,
}

pub fn router(
    canonical_origin: &str,
    dsn: &str,
    redis_url: &str,
    rabbitmq_url: Option<String>,
    memcached_address: SocketAddr,
    cache_prefix: String,
    locale_dir: &Path,
) -> Result<Router, Box<dyn Error>> {
    let Some(host) = canonical_origin.strip_prefix("https://") else {
        return Err("The readiness route requires an HTTPS origin".into());
    };
    if origin(canonical_origin).as_deref() != Some(canonical_origin) {
        return Err("The readiness route requires a canonical origin".into());
    }
    if !memcached_address.ip().is_loopback() {
        return Err("The readiness route requires a local Memcached address".into());
    }
    memcached::validate_key(&format!("{cache_prefix}health_check_{}", "a".repeat(32)))?;
    let redis = redis::Client::open(redis_url)?;
    if redis.get_connection_info().redis_settings().db() != 0 {
        return Err("The readiness route checks Django's Redis database 0".into());
    }
    let state = Readiness {
        host: HeaderValue::from_str(host)?,
        postgres: postgres_connection::local_config(dsn, "Readiness")?,
        redis,
        rabbitmq_url,
        memcached_address,
        cache_prefix,
        locales: Locales::load(locale_dir)?,
        slots: Semaphore::new(4),
    };
    Ok(Router::new()
        .route(PATH, get(health).fallback(|| async { fallback() }))
        .with_state(Arc::new(state)))
}

async fn health(State(state): State<Arc<Readiness>>, uri: Uri, headers: HeaderMap) -> Response {
    if uri.path_and_query().map(|value| value.as_str()) != Some(PATH)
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
    let Ok(_slot) = state.slots.try_acquire() else {
        return fallback();
    };
    let language = Locales::for_request(&headers);
    let (status, body) = match state.check().await {
        Ok(()) => (
            StatusCode::OK,
            b"{\"result\":\"success\",\"msg\":\"\"}\n".to_vec(),
        ),
        Err(message) => {
            #[derive(Serialize)]
            struct NotReady<'a> {
                result: &'static str,
                msg: &'a str,
                code: &'static str,
            }
            let mut body = serde_json::to_vec(&NotReady {
                result: "error",
                msg: state.locales.gettext(language, message),
                code: "SERVER_NOT_READY",
            })
            .expect("readiness response serializes in memory");
            body.push(b'\n');
            (StatusCode::INTERNAL_SERVER_ERROR, body)
        }
    };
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

impl Readiness {
    async fn check(&self) -> Result<(), &'static str> {
        let migrations = timeout(TIMEOUT, async {
            let db = postgres_connection::open(&self.postgres, true).await?;
            let row = db
                .query_one("SELECT EXISTS (SELECT 1 FROM zulip.django_migrations)", &[])
                .await
                .map_err(std::io::Error::other)?;
            row.try_get::<_, bool>(0).map_err(std::io::Error::other)
        })
        .await;
        match migrations {
            Ok(Ok(true)) => (),
            Ok(Ok(false)) => return Err("Database is empty"),
            _ => return Err("Cannot query postgresql"),
        }
        if let Some(url) = &self.rabbitmq_url {
            let broker = timeout(TIMEOUT, async {
                let connection = Connection::connect(url, ConnectionProperties::default()).await?;
                connection.create_channel().await
            })
            .await;
            if !matches!(broker, Ok(Ok(_))) {
                return Err("Cannot query rabbitmq");
            }
        }
        let redis = timeout(TIMEOUT, async {
            let mut connection = self.redis.get_multiplexed_async_connection().await?;
            redis::cmd("PING")
                .query_async::<String>(&mut connection)
                .await
        })
        .await;
        if !matches!(redis, Ok(Ok(answer)) if answer == "PONG") {
            return Err("Cannot query redis");
        }
        let key = format!(
            "{}health_check_{}",
            self.cache_prefix,
            Alphanumeric.sample_string(&mut rand::rng(), 32),
        );
        let value = Alphanumeric.sample_string(&mut rand::rng(), 32);
        let address = self.memcached_address;
        match tokio::task::spawn_blocking(move || {
            memcached::health_round_trip(address, &key, &value)
        })
        .await
        {
            Ok(Ok(true)) => Ok(()),
            Ok(Ok(false)) => Err("Cannot write to memcached"),
            _ => Err("Cannot query memcached"),
        }
    }
}

fn fallback() -> Response {
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", "@zulip_django_readiness")],
    )
        .into_response()
}
