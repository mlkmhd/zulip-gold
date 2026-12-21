use std::{
    collections::{HashMap, HashSet, hash_map::Entry},
    num::NonZeroU16,
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    Router,
    body::{Body, Bytes, to_bytes},
    extract::{Path, Request, State},
    http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{any, post},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ctutils::CtEq;
use hyper_util::{
    client::legacy::{Client, connect::HttpConnector},
    rt::TokioExecutor,
};
use serde::Deserialize;
use tokio::{sync::oneshot, time::timeout};

const SECRET: &str = "x-zulip-event-secret";
const POLL: &str = "x-zulip-event-poll";
const WAIT: &str = "x-zulip-event-wait";
const RESULT: &str = "x-zulip-event-result";
const REDIRECT: &str = "x-accel-redirect";
const CONTROL_TIMEOUT: Duration = Duration::from_secs(8);
const POLL_TIMEOUT: Duration = Duration::from_secs(65);
const MAX_REQUEST_BYTES: usize = 1024 * 1024;

struct Gateway {
    client: Client<HttpConnector, Body>,
    first_port: NonZeroU16,
    ports: HashSet<NonZeroU16>,
    secret: HeaderValue,
    pending: Mutex<HashMap<String, oneshot::Sender<Response>>>,
}

pub fn router(ports: &[NonZeroU16], secret: &str) -> Result<Router, &'static str> {
    let first_port = *ports
        .first()
        .ok_or("At least one Tornado port is required")?;
    if secret.len() != 64 || !hexadecimal(secret) {
        return Err("ZULIP_RUST_EVENT_TRANSPORT_SECRET must be a 32-byte hexadecimal secret");
    }
    let mut connector = HttpConnector::new();
    connector.set_connect_timeout(Some(Duration::from_secs(2)));
    let state = Arc::new(Gateway {
        client: Client::builder(TokioExecutor::new()).build(connector),
        first_port,
        ports: ports.iter().copied().collect(),
        secret: HeaderValue::from_str(secret).expect("hexadecimal header value"),
        pending: Mutex::default(),
    });
    Ok(Router::new()
        .route("/api/v1/events", any(events))
        .route("/json/events", any(events))
        .route("/internal/rust_event_result/{token}", post(complete))
        .with_state(state))
}

fn hexadecimal(value: &str) -> bool {
    value
        .bytes()
        .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

struct PendingPoll {
    gateway: Arc<Gateway>,
    token: String,
}

impl Drop for PendingPoll {
    fn drop(&mut self) {
        self.gateway
            .pending
            .lock()
            .expect("pending polls")
            .remove(&self.token);
    }
}

impl Gateway {
    fn register(self: &Arc<Self>) -> (PendingPoll, oneshot::Receiver<Response>) {
        let mut pending = self.pending.lock().expect("pending polls");
        loop {
            let token = format!("{:032x}", rand::random::<u128>());
            if let Entry::Vacant(entry) = pending.entry(token.clone()) {
                let (sender, receiver) = oneshot::channel();
                entry.insert(sender);
                return (
                    PendingPoll {
                        gateway: Arc::clone(self),
                        token,
                    },
                    receiver,
                );
            }
        }
    }

    async fn cancel(&self, port: NonZeroU16, token: &str) {
        let request = Request::post(format!(
            "http://127.0.0.1:{port}/internal/rust_event_cancel/{token}"
        ))
        .header(SECRET, &self.secret)
        .body(Body::empty())
        .expect("validated local cancellation request");
        let _ = timeout(Duration::from_secs(2), self.client.request(request)).await;
    }

    async fn upstream(
        &self,
        request: &EventRequest,
        ticket: Option<&str>,
    ) -> Result<(NonZeroU16, Response), NonZeroU16> {
        let mut port = self.first_port;
        for _ in 0..2 {
            let mut forwarded = Request::builder()
                .method(request.method.clone())
                .uri(format!("http://127.0.0.1:{port}{}", request.path))
                .body(Body::from(request.body.clone()))
                .map_err(|_| port)?;
            *forwarded.headers_mut() = request.headers.clone();
            if let Some(ticket) = ticket {
                forwarded.headers_mut().insert(SECRET, self.secret.clone());
                forwarded
                    .headers_mut()
                    .insert(POLL, HeaderValue::from_str(ticket).expect("hex token"));
            }
            let response = timeout(CONTROL_TIMEOUT, self.client.request(forwarded))
                .await
                .map_err(|_| port)?
                .map_err(|_| port)?;
            let Some(redirect) = response.headers().get(REDIRECT) else {
                return Ok((port, response.map(Body::new)));
            };
            port = redirected_port(redirect, &request.path, &self.ports, port).ok_or(port)?;
        }
        Err(port)
    }
}

fn redirected_port(
    header: &HeaderValue,
    request_path: &str,
    ports: &HashSet<NonZeroU16>,
    current: NonZeroU16,
) -> Option<NonZeroU16> {
    let value = header.to_str().ok()?.strip_prefix("/internal/tornado/")?;
    let (port, path) = value.split_once('/')?;
    let port = port.parse().ok()?;
    (port != current && ports.contains(&port) && request_path.strip_prefix('/')? == path)
        .then_some(port)
}

fn strip_proxy_headers(headers: &mut HeaderMap) {
    let connection_headers: Vec<_> = headers
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .filter_map(|name| name.trim().parse::<HeaderName>().ok())
        .collect();
    for name in connection_headers {
        headers.remove(name);
    }
    for name in [
        "connection",
        "keep-alive",
        "proxy-authenticate",
        "proxy-authorization",
        "te",
        "trailer",
        "transfer-encoding",
        "upgrade",
        SECRET,
        POLL,
        WAIT,
        RESULT,
        REDIRECT,
    ] {
        headers.remove(name);
    }
}

struct EventRequest {
    method: Method,
    path: String,
    headers: HeaderMap,
    body: Bytes,
}

fn unavailable() -> Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        r#"{"result":"error","msg":"Event service unavailable","code":"INTERNAL_SERVER_ERROR"}"#,
    )
        .into_response()
}

async fn events(State(gateway): State<Arc<Gateway>>, request: Request) -> Response {
    let (mut parts, body) = request.into_parts();
    let Ok(body) = to_bytes(body, MAX_REQUEST_BYTES).await else {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    };
    strip_proxy_headers(&mut parts.headers);
    let request = EventRequest {
        method: parts.method,
        path: parts
            .uri
            .path_and_query()
            .expect("matched event URI")
            .as_str()
            .to_owned(),
        headers: parts.headers,
        body,
    };
    if request.method != Method::GET {
        return match gateway.upstream(&request, None).await {
            Ok((_, mut response)) => {
                strip_proxy_headers(response.headers_mut());
                response
            }
            Err(_) => unavailable(),
        };
    }

    // Let registration finish even if the client drops the request during
    // authentication. That tells cancellation which Tornado shard owns the poll.
    let (connection, disconnected) = oneshot::channel::<()>();
    let result = tokio::spawn(wait_for_events(gateway, request, disconnected)).await;
    drop(connection);
    result.unwrap_or_else(|_| unavailable())
}

async fn wait_for_events(
    gateway: Arc<Gateway>,
    request: EventRequest,
    disconnected: oneshot::Receiver<()>,
) -> Response {
    let (poll, receiver) = gateway.register();
    let (port, mut response) = match gateway.upstream(&request, Some(&poll.token)).await {
        Ok(reply) => reply,
        Err(port) => {
            gateway.cancel(port, &poll.token).await;
            return unavailable();
        }
    };
    drop(request);
    let wait = response.headers().get(WAIT);
    if wait.is_none() {
        strip_proxy_headers(response.headers_mut());
        return response;
    }
    if response.status() != StatusCode::ACCEPTED || !wait.is_some_and(|value| value == &poll.token)
    {
        gateway.cancel(port, &poll.token).await;
        return unavailable();
    }
    drop(response);
    tokio::select! {
        _ = disconnected => {}
        outcome = timeout(POLL_TIMEOUT, receiver) => {
            if let Ok(Ok(response)) = outcome {
                return response;
            }
        }
    }
    gateway.cancel(port, &poll.token).await;
    unavailable()
}

#[derive(Deserialize)]
struct Callback {
    status: u16,
    headers: Vec<(String, String)>,
}

impl Callback {
    fn response(self, body: Bytes) -> Option<Response> {
        let mut response = Response::new(Body::from(body));
        *response.status_mut() = StatusCode::from_u16(self.status).ok()?;
        for (name, value) in self.headers {
            response.headers_mut().append(
                HeaderName::from_bytes(name.as_bytes()).ok()?,
                HeaderValue::from_str(&value).ok()?,
            );
        }
        strip_proxy_headers(response.headers_mut());
        Some(response)
    }
}

async fn complete(
    State(gateway): State<Arc<Gateway>>,
    Path(token): Path<String>,
    request: Request,
) -> StatusCode {
    if token.len() != 32
        || !hexadecimal(&token)
        || !request
            .headers()
            .get(SECRET)
            .is_some_and(|value| bool::from(value.as_bytes().ct_eq(gateway.secret.as_bytes())))
    {
        return StatusCode::NOT_FOUND;
    }
    if !gateway
        .pending
        .lock()
        .expect("pending polls")
        .contains_key(&token)
    {
        return StatusCode::NOT_FOUND;
    }
    let Some(metadata) = request
        .headers()
        .get(RESULT)
        .and_then(|value| STANDARD.decode(value.as_bytes()).ok())
        .and_then(|metadata| serde_json::from_slice::<Callback>(&metadata).ok())
    else {
        return StatusCode::BAD_REQUEST;
    };
    let Ok(body) = to_bytes(request.into_body(), usize::MAX).await else {
        return StatusCode::BAD_REQUEST;
    };
    let Some(response) = metadata.response(body) else {
        return StatusCode::BAD_REQUEST;
    };
    let sender = gateway
        .pending
        .lock()
        .expect("pending polls")
        .remove(&token);
    if sender.is_some_and(|sender| sender.send(response).is_ok()) {
        StatusCode::NO_CONTENT
    } else {
        StatusCode::NOT_FOUND
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_only_configured_shard_redirects_for_the_same_request() {
        let first = NonZeroU16::new(9991).unwrap();
        let second = NonZeroU16::new(9992).unwrap();
        let ports = HashSet::from([first, second]);
        let path = "/api/v1/events?queue_id=1%3A2&last_event_id=-1";
        assert_eq!(
            redirected_port(
                &HeaderValue::from_str(&format!("/internal/tornado/9992{path}")).unwrap(),
                path,
                &ports,
                first,
            ),
            Some(second)
        );
        for value in [
            format!("/internal/tornado/9991{path}"),
            format!("/internal/tornado/9993{path}"),
            "/internal/tornado/9992/api/v1/events".to_owned(),
            format!("http://127.0.0.1:9992{path}"),
        ] {
            assert_eq!(
                redirected_port(&HeaderValue::from_str(&value).unwrap(), path, &ports, first),
                None
            );
        }
    }
}
