use std::{error::Error, future::Future, num::NonZeroU16, time::Duration};

use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode, header},
};
use hyper_util::{
    client::legacy::{Client, connect::HttpConnector},
    rt::TokioExecutor,
};
use serde_json::{Map, Value};
use tokio::time::timeout;

use crate::queue_worker;

const DELIVERY_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_REPLY_BYTES: usize = 128 * 1024 * 1024;
const SECRET_HEADER: &str = "x-zulip-event-notice-secret";
const QUEUE_HEADER: &str = "x-zulip-event-notice-queue";

pub async fn run(
    broker: &str,
    port: NonZeroU16,
    sharded: bool,
    secret: &str,
    shutdown: impl Future<Output = ()>,
) -> Result<(), Box<dyn Error>> {
    if secret.len() != 64
        || !secret
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err("ZULIP_RUST_EVENT_NOTICE_SECRET must be a 32-byte hexadecimal secret".into());
    }
    let queue = if sharded {
        format!("notify_tornado_port_{port}")
    } else {
        "notify_tornado".to_owned()
    };
    let endpoint = format!("http://127.0.0.1:{port}/internal/rust_event_notice");
    let mut connector = HttpConnector::new();
    connector.set_connect_timeout(Some(Duration::from_secs(2)));
    let client = Client::builder(TokioExecutor::new()).build(connector);
    queue_worker::consume_with_retries(broker, &queue, shutdown, true, async |deliveries| {
        let request = Request::post(&endpoint)
            .header(SECRET_HEADER, secret)
            .header(QUEUE_HEADER, &queue)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(deliveries[0].data.clone()))?;
        timeout(DELIVERY_TIMEOUT, async {
            let response = client.request(request).await?;
            if response.status() == StatusCode::NO_CONTENT {
                return Ok(Vec::new());
            }
            if response.status() != StatusCode::OK {
                return Err(
                    format!("Tornado rejected the event notice ({})", response.status()).into(),
                );
            }
            let bytes = to_bytes(Body::new(response.into_body()), MAX_REPLY_BYTES).await?;
            let retry = String::from_utf8(bytes.to_vec())?;
            serde_json::from_str::<Map<String, Value>>(&retry)?;
            Ok(vec![retry])
        })
        .await?
    })
    .await
}
