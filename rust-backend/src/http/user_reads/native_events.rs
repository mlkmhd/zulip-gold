use std::{
    collections::{HashMap, HashSet, VecDeque},
    fs, io,
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use axum::{
    extract::{Request, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use ctutils::CtEq;
use rand::distr::{Alphanumeric, SampleString};
use serde_json::{Value, json};
use tokio::{sync::watch, time::timeout};

use super::{
    ApiError, Form, Locales, NEVER_CACHE, SessionLookup, UserReads, alert_words, error_response,
    event_register, read_message, subdomain,
};

const QUEUE_LIMIT: usize = 4096;
const USER_QUEUE_LIMIT: usize = 16;
const EVENT_LIMIT: usize = 256;
const IDLE_TIMEOUT: Duration = Duration::from_secs(600);
const HEARTBEAT: Duration = Duration::from_secs(25);
const NOTICE_QUEUE: &str = "notify_tornado";

#[derive(Clone)]
pub(in crate::http) struct NativeEvents {
    secret: Arc<str>,
    queues: Arc<Mutex<HashMap<String, Queue>>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Owner {
    realm: i32,
    user: i32,
}

struct Queue {
    owner: Owner,
    rendered: bool,
    updates: bool,
    touched: Instant,
    through: i64,
    newest: i64,
    pending: VecDeque<Item>,
    changed: watch::Sender<()>,
}

#[derive(Clone, Copy)]
struct Item {
    id: i64,
    notice: Option<Notice>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Notice {
    Message(i64),
    Update(i64),
}

impl Queue {
    fn push(&mut self, notice: Option<Notice>) {
        self.newest += 1;
        self.pending.push_back(Item {
            id: self.newest,
            notice,
        });
        self.changed.send_replace(());
    }

    fn read(&mut self, through: i64) -> Result<(), QueueError> {
        if through < self.through || through > self.newest {
            return Err(failure(
                StatusCode::BAD_REQUEST,
                "BAD_REQUEST",
                "Invalid event cursor",
            ));
        }
        self.through = through;
        self.touched = Instant::now();
        while self.pending.front().is_some_and(|item| item.id <= through) {
            self.pending.pop_front();
        }
        Ok(())
    }
}

impl NativeEvents {
    pub(in crate::http) fn load(path: &Path) -> io::Result<Self> {
        let secret = fs::read_to_string(path)?;
        let secret = secret.trim_end_matches(['\r', '\n']);
        if secret.len() != 64
            || !secret
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        {
            return Err(io::Error::other(
                "Expected a 64-character hexadecimal event notice secret",
            ));
        }
        Ok(Self {
            secret: Arc::from(secret),
            queues: Arc::default(),
        })
    }

    fn register(&self, owner: Owner, rendered: bool, updates: bool) -> Option<String> {
        let mut queues = self.queues.lock().expect("event registry lock");
        queues.retain(|_, queue| queue.touched.elapsed() < IDLE_TIMEOUT);
        if queues.len() >= QUEUE_LIMIT
            || queues.values().filter(|queue| queue.owner == owner).count() >= USER_QUEUE_LIMIT
        {
            return None;
        }
        let mut id = Alphanumeric.sample_string(&mut rand::rng(), 32);
        while queues.contains_key(&id) {
            id = Alphanumeric.sample_string(&mut rand::rng(), 32);
        }
        queues.insert(
            id.clone(),
            Queue {
                owner,
                rendered,
                updates,
                touched: Instant::now(),
                through: -1,
                newest: -1,
                pending: VecDeque::new(),
                changed: watch::channel(()).0,
            },
        );
        Some(id)
    }

    async fn poll(
        &self,
        owner: Owner,
        id: &str,
        through: i64,
        blocking: bool,
    ) -> Result<(bool, Vec<Item>), QueueError> {
        let mut heartbeat = false;
        loop {
            let mut changed = {
                let mut queues = self.queues.lock().expect("event registry lock");
                let queue = owned_queue(&mut queues, owner, id).ok_or_else(unknown_queue)?;
                queue.read(through)?;
                if heartbeat && queue.pending.is_empty() {
                    queue.push(None);
                }
                if !blocking || !queue.pending.is_empty() {
                    return Ok((queue.rendered, queue.pending.iter().copied().collect()));
                }
                queue.changed.subscribe()
            };
            heartbeat = timeout(HEARTBEAT, changed.changed()).await.is_err();
        }
    }

    fn accept(&self, notice: &Value) {
        let Some(event) = notice.get("event") else {
            return;
        };
        let change = match event["type"].as_str() {
            Some("message") => event["message"].as_i64().map(Notice::Message),
            Some("update_message") => event["message_id"].as_i64().map(Notice::Update),
            _ => None,
        };
        let (Some(change), Some(users)) = (change, notice["users"].as_array()) else {
            return;
        };
        let recipients: HashSet<_> = users
            .iter()
            .filter_map(|user| i32::try_from(user["id"].as_i64()?).ok())
            .collect();
        let mut queues = self.queues.lock().expect("event registry lock");
        queues.retain(|_, queue| {
            if queue.touched.elapsed() >= IDLE_TIMEOUT {
                return false;
            }
            if !recipients.contains(&queue.owner.user) {
                return true;
            }
            let wanted = match change {
                Notice::Message(_) => !queue.pending.iter().any(|item| item.notice == Some(change)),
                Notice::Update(_) => queue.updates,
            };
            if wanted {
                if queue.pending.len() >= EVENT_LIMIT {
                    return false;
                }
                queue.push(Some(change));
            }
            true
        });
    }
}

fn owned_queue<'a>(
    queues: &'a mut HashMap<String, Queue>,
    owner: Owner,
    id: &str,
) -> Option<&'a mut Queue> {
    queues
        .get_mut(id)
        .filter(|queue| queue.owner == owner && queue.touched.elapsed() < IDLE_TIMEOUT)
}

#[derive(Debug)]
struct QueueError {
    status: StatusCode,
    code: &'static str,
    message: &'static str,
}

impl IntoResponse for QueueError {
    fn into_response(self) -> Response {
        json_response(
            self.status,
            json!({"result":"error","msg":self.message,"code":self.code}),
        )
    }
}

fn failure(status: StatusCode, code: &'static str, message: &'static str) -> QueueError {
    QueueError {
        status,
        code,
        message,
    }
}

fn json_response(status: StatusCode, value: Value) -> Response {
    (
        status,
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::CACHE_CONTROL, NEVER_CACHE),
        ],
        value.to_string(),
    )
        .into_response()
}

fn unknown_queue() -> QueueError {
    failure(
        StatusCode::BAD_REQUEST,
        "BAD_EVENT_QUEUE_ID",
        "Unknown or expired event queue",
    )
}

enum Action {
    Register,
    Poll,
    Delete,
}

pub(in crate::http) async fn register(
    State(state): State<UserReads>,
    request: Request,
) -> Response {
    client_request(state, request, Action::Register).await
}

pub(in crate::http) async fn poll(State(state): State<UserReads>, request: Request) -> Response {
    client_request(state, request, Action::Poll).await
}

pub(in crate::http) async fn delete(State(state): State<UserReads>, request: Request) -> Response {
    client_request(state, request, Action::Delete).await
}

async fn client_request(state: UserReads, request: Request, action: Action) -> Response {
    let path = request.uri().path().to_owned();
    let headers = request.headers().clone();
    let browser = path.starts_with("/json/");
    let render_error = |error| {
        error_response(
            error,
            &state.locales,
            Locales::for_request(&headers),
            &headers,
            &path,
            browser,
        )
    };
    let (database, owner, rules) = match authenticate(&state, &headers, browser).await {
        Ok(authenticated) => authenticated,
        Err(error) => return render_error(error),
    };
    let events = state
        .native_events
        .as_ref()
        .expect("native events configured");
    let form = match action {
        Action::Poll => Form::from_query(request.uri().query()),
        Action::Register | Action::Delete => Form::parse_without_uploads(request).await,
    };
    let bad_form = || {
        failure(
            StatusCode::BAD_REQUEST,
            "BAD_REQUEST",
            "Invalid request parameters",
        )
        .into_response()
    };
    if browser && !matches!(action, Action::Poll) {
        let Ok(form) = &form else {
            return bad_form();
        };
        let sessions = state
            .sessions
            .as_ref()
            .expect("browser event sessions configured");
        let scheme = state
            .web_post_scheme
            .expect("browser event writes configured");
        let form_token = match action {
            Action::Register => form.post_value("csrfmiddlewaretoken"),
            _ => None,
        };
        if let Err(error) =
            scheme.validate(&headers, sessions.unique_csrf_cookie(&headers), form_token)
        {
            return render_error(ApiError::Csrf(error));
        }
    }
    let mut limit = None;
    if let Err(error) = state.limit(owner.user, &rules, &mut limit).await {
        let mut response = render_error(error);
        if let Some(limit) = limit {
            limit.set_headers(response.headers_mut());
        }
        return response;
    }
    let Ok(form) = form else {
        return bad_form();
    };
    let response = match action {
        Action::Register => register_queue(events, &database, owner, &form, browser).await,
        Action::Delete => delete_queue(events, owner, &form),
        Action::Poll => poll_events(&state, &database, events, owner, &form).await,
    };
    let mut response = match response {
        Ok(value) => json_response(StatusCode::OK, value),
        Err(error) => error.into_response(),
    };
    if let Some(limit) = limit {
        limit.set_headers(response.headers_mut());
    }
    response
}

async fn authenticate(
    state: &UserReads,
    headers: &HeaderMap,
    browser: bool,
) -> Result<(Arc<tokio_postgres::Client>, Owner, String), ApiError> {
    if !browser {
        let (database, user) = state.authenticate(headers).await?;
        return Ok((
            database,
            Owner {
                realm: user.realm_id,
                user: user.id,
            },
            user.rate_limits,
        ));
    }
    let target = subdomain(headers, &state.external_host).ok_or(ApiError::InvalidHost)?;
    if headers.contains_key(header::AUTHORIZATION)
        || [
            header::COOKIE,
            header::ORIGIN,
            header::REFERER,
            header::HeaderName::from_static("x-csrftoken"),
        ]
        .into_iter()
        .any(|name| headers.get_all(name).iter().count() > 1)
    {
        return Err(ApiError::BadRequest(
            "Invalid browser event request headers",
        ));
    }
    let sessions = state
        .sessions
        .as_ref()
        .expect("browser event sessions configured");
    let SessionLookup::User(user, database) = sessions
        .lookup(&state.database, headers)
        .await
        .map_err(ApiError::database_unavailable)?
    else {
        return Err(ApiError::MissingAuthentication);
    };
    if user.realm_deactivated {
        return Err(ApiError::DeactivatedRealm);
    }
    if user.subdomain != target || !user.active || user.is_bot {
        return Err(ApiError::MissingAuthentication);
    }
    Ok((
        database,
        Owner {
            realm: user.realm_id,
            user: user.id,
        },
        user.rate_limits,
    ))
}

async fn register_queue(
    events: &NativeEvents,
    database: &tokio_postgres::Client,
    owner: Owner,
    form: &Form,
    browser: bool,
) -> Result<Value, QueueError> {
    let parse_list = |field| {
        form.value(field)
            .and_then(|value| serde_json::from_str::<Vec<String>>(value).ok())
    };
    let Some(types) = parse_list("event_types") else {
        return Err(unsupported());
    };
    let Some(snapshot) = parse_list("fetch_event_types") else {
        return Err(unsupported());
    };
    let mut fields = vec![
        "client",
        "apply_markdown",
        "event_types",
        "fetch_event_types",
    ];
    if browser {
        fields.push("csrfmiddlewaretoken");
    }
    if !types.iter().any(|kind| kind == "message")
        || types.iter().any(|kind| match kind.as_str() {
            "message" | "heartbeat" => false,
            "update_message" => !browser,
            _ => true,
        })
        || snapshot
            .iter()
            .any(|kind| !matches!(kind.as_str(), "message" | "alert_words"))
        || !form.ignored_parameters(&fields).is_empty()
    {
        return Err(unsupported());
    }
    let rendered = form
        .json_bool("apply_markdown")
        .map_err(|_| unsupported())?
        .unwrap_or(false);
    let updates = types.iter().any(|kind| kind == "update_message");
    let queue_id = events.register(owner, rendered, updates).ok_or_else(|| {
        failure(
            StatusCode::TOO_MANY_REQUESTS,
            "RATE_LIMIT_HIT",
            "Too many active event queues",
        )
    })?;
    // Queue messages before reading the initial state so a concurrent send
    // can still be fetched from the initial cursor.
    let state = initial_snapshot(database, owner, &snapshot).await;
    let Ok(mut state) = state else {
        events
            .queues
            .lock()
            .expect("event registry lock")
            .remove(&queue_id);
        return Err(failure(
            StatusCode::SERVICE_UNAVAILABLE,
            "SERVICE_UNAVAILABLE",
            "Initial event state unavailable",
        ));
    };
    state["result"] = "success".into();
    state["msg"] = "".into();
    state["queue_id"] = queue_id.into();
    state["last_event_id"] = (-1).into();
    state["idle_queue_timeout_secs"] = IDLE_TIMEOUT.as_secs().into();
    Ok(state)
}

async fn initial_snapshot(
    database: &tokio_postgres::Client,
    owner: Owner,
    types: &[String],
) -> Result<Value, tokio_postgres::Error> {
    let mut state = json!({});
    if types.iter().any(|kind| kind == "message") {
        state["max_message_id"] = event_register::max_message_id(database, owner.user)
            .await?
            .into();
    }
    if types.iter().any(|kind| kind == "alert_words") {
        state["alert_words"] = json!(alert_words::list(database, owner.user).await?);
    }
    Ok(state)
}

fn unsupported() -> QueueError {
    failure(
        StatusCode::NOT_IMPLEMENTED,
        "BAD_REQUEST",
        "Unsupported event queue parameters",
    )
}

fn delete_queue(events: &NativeEvents, owner: Owner, form: &Form) -> Result<Value, QueueError> {
    let id = form.value("queue_id").ok_or_else(unknown_queue)?;
    let mut queues = events.queues.lock().expect("event registry lock");
    owned_queue(&mut queues, owner, id).ok_or_else(unknown_queue)?;
    queues.remove(id);
    Ok(json!({"result":"success","msg":""}))
}

async fn poll_events(
    state: &UserReads,
    database: &tokio_postgres::Client,
    events: &NativeEvents,
    owner: Owner,
    form: &Form,
) -> Result<Value, QueueError> {
    let id = form.value("queue_id").ok_or_else(unknown_queue)?;
    let through = form
        .value("last_event_id")
        .and_then(|value| value.parse::<i64>().ok())
        .ok_or_else(|| {
            failure(
                StatusCode::BAD_REQUEST,
                "BAD_REQUEST",
                "Expected an event cursor",
            )
        })?;
    let blocking = !form
        .json_bool("dont_block")
        .map_err(|_| {
            failure(
                StatusCode::BAD_REQUEST,
                "BAD_REQUEST",
                "Expected a boolean dont_block",
            )
        })?
        .unwrap_or(false);
    let (rendered, items) = events.poll(owner, id, through, blocking).await?;
    let avatars = state
        .own_profile_rehearsal
        .as_deref()
        .or(state.peer_profile_rehearsal.as_deref());
    let mut output = Vec::with_capacity(items.len());
    for item in items {
        let mut event = json!({"id":item.id,"type":"heartbeat"});
        if let Some(notice) = item.notice {
            let message = match notice {
                Notice::Message(id) | Notice::Update(id) => id,
            };
            let selection = read_message::Selection::for_row(message, rendered, false);
            let outcome = selection
                .read(database, owner.user, owner.realm, "API", avatars)
                .await
                .map_err(|_| {
                    failure(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "SERVICE_UNAVAILABLE",
                        "Message lookup failed",
                    )
                })?;
            if let read_message::Outcome::Present(payload) = outcome {
                let mut message = payload.message;
                let flags = message
                    .as_object_mut()
                    .and_then(|fields| fields.remove("flags"))
                    .unwrap_or_else(|| json!([]));
                event = match notice {
                    Notice::Message(_) => {
                        json!({"id":item.id,"type":"message","message":message,"flags":flags})
                    }
                    Notice::Update(id) => {
                        json!({"id":item.id,"type":"update_message","message_id":id,"message":message,"flags":flags})
                    }
                };
            }
        }
        output.push(event);
    }
    Ok(json!({"result":"success","msg":"","events":output}))
}

pub(in crate::http) async fn receive(
    State(state): State<UserReads>,
    headers: HeaderMap,
    request: Request,
) -> Response {
    let events = state
        .native_events
        .as_ref()
        .expect("native events configured");
    let authorized = headers
        .get("x-zulip-event-notice-secret")
        .is_some_and(|candidate| bool::from(events.secret.as_bytes().ct_eq(candidate.as_bytes())));
    if !authorized
        || headers
            .get("x-zulip-event-notice-queue")
            .and_then(|header| header.to_str().ok())
            != Some(NOTICE_QUEUE)
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Ok(bytes) = axum::body::to_bytes(request.into_body(), 4 * 1024 * 1024).await else {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    };
    let Ok(notice) = serde_json::from_slice(&bytes) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    events.accept(&notice);
    StatusCode::NO_CONTENT.into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn dispatches_only_to_the_target_and_retains_unacknowledged_events() {
        let registry = NativeEvents {
            secret: "".into(),
            queues: Arc::default(),
        };
        let sender = Owner { realm: 1, user: 2 };
        let other_user = Owner { realm: 1, user: 3 };
        let other_realm = Owner { realm: 2, user: 2 };
        let queue = registry.register(sender, false, false).unwrap();
        let other = registry.register(other_user, false, true).unwrap();
        let notice = json!({"event":{"type":"message","message":42},"users":[{"id":2}]});
        registry.accept(&notice);
        registry.accept(&notice);
        for owner in [other_user, other_realm] {
            assert!(registry.poll(owner, &queue, -1, false).await.is_err());
        }
        assert!(
            registry
                .poll(other_user, &other, -1, false)
                .await
                .unwrap()
                .1
                .is_empty()
        );
        for _ in 0..2 {
            let (_, items) = registry.poll(sender, &queue, -1, false).await.unwrap();
            assert_eq!(items.len(), 1);
            assert_eq!(items[0].id, 0);
            assert!(items[0].notice == Some(Notice::Message(42)));
        }
        assert!(
            registry
                .poll(sender, &queue, 0, false)
                .await
                .unwrap()
                .1
                .is_empty()
        );
        assert!(registry.poll(sender, &queue, -1, false).await.is_err());

        let update =
            json!({"event":{"type":"update_message","message_id":42},"users":[{"id":2},{"id":3}]});
        registry.accept(&update);
        assert!(
            registry
                .poll(sender, &queue, 0, false)
                .await
                .unwrap()
                .1
                .is_empty()
        );
        let (_, edits) = registry.poll(other_user, &other, -1, false).await.unwrap();
        assert_eq!(edits.len(), 1);
        assert!(edits[0].notice == Some(Notice::Update(42)));
    }
}
