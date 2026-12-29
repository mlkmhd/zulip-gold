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

use super::super::{
    channel_details::{self, OwnRoster},
    channel_folders, dm_pin, message_access, message_unread_details, muted_user_write,
    oauth_video_call::Provider as CallProvider,
    own_profile::ProfileReadRehearsal,
    realm_presence,
    unicode_lowercase::UnicodeLowercase,
    user_status_read, user_topics, video_call_create,
};
use super::{
    ApiError, Form, Locales, NEVER_CACHE, PresenceWritePolicy, SessionLookup, UserReads,
    additional_registration_state, alert_words, browser_registration_state, drafts, error_response,
    event_register, navigation_views, read_message, realm_metadata_snapshot,
    realm_registration_snapshot, saved_snippets,
    scheduled_messages::{self, JobKind},
    settings_snapshot, subdomain, user_directory_snapshot,
};
use crate::group_listing::load_user_group_listing;

const QUEUE_LIMIT: usize = 4096;
const USER_QUEUE_LIMIT: usize = 16;
const EVENT_LIMIT: usize = 256;
const IDLE_TIMEOUT: Duration = Duration::from_secs(600);
const HEARTBEAT: Duration = Duration::from_secs(25);
const NOTICE_QUEUE: &str = "notify_tornado";

#[derive(Clone)]
pub(in crate::http) struct NativeEvents {
    secret: Arc<str>,
    missed_email: bool,
    queues: Arc<Mutex<HashMap<String, Queue>>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Owner {
    realm: i32,
    user: i32,
}

#[derive(Clone, Copy, Default)]
struct Subscription {
    rendered: bool,
    messages: bool,
    updates: bool,
    url_embed_data: bool,
    deletes: bool,
    reactions: bool,
    submessages: bool,
    flags: bool,
    scheduled_messages: bool,
    reminders: bool,
    saved_snippets: bool,
    drafts: bool,
    navigation_view: bool,
    user_topic: bool,
    muted_topics: bool,
    direct_conversation: bool,
    user_group: bool,
    include_deactivated_groups: bool,
    channel_folder: bool,
    stream: bool,
    user_settings: bool,
    alert_words: bool,
    muted_users: bool,
    user_status: bool,
    realm_domains: bool,
    realm_linkifiers: bool,
    realm_playgrounds: bool,
    realm_user: bool,
    realm_bot: bool,
    realm: bool,
    onboarding: bool,
    custom_profile_fields: bool,
    pronouns: bool,
    device: bool,
    default_stream_groups: bool,
    call_credentials: [bool; CallProvider::ALL.len()],
    incomplete_users: bool,
    client_gravatar: bool,
    linkifier_url_template: bool,
    realm_defaults: bool,
    channel_subscription: bool,
    default_channels: bool,
    subscription_roster: Option<OwnRoster>,
    include_archived_channels: bool,
    notification_settings_null: bool,
    presence: Option<PresenceFormat>,
    typing: bool,
    stream_typing_notifications: bool,
    empty_topic_name: bool,
}

struct Queue {
    owner: Owner,
    subscription: Subscription,
    touched: Instant,
    through: i64,
    newest: i64,
    pending: VecDeque<Item>,
    changed: watch::Sender<()>,
}

#[derive(Clone)]
struct Item {
    id: i64,
    notice: Option<Notice>,
}

#[derive(Clone, PartialEq, Eq)]
enum Notice {
    Message(i64, Option<Arc<str>>),
    Update(i64, Arc<Value>),
    UrlEmbedData(Arc<Value>),
    Delete(i64, Arc<Value>),
    Reaction(i64, Arc<Value>),
    Submessage(i64, Arc<Value>),
    Flags(Arc<Value>),
    Scheduled(JobKind, ScheduledChange, i64),
    SavedSnippets(Arc<Value>),
    Drafts(Arc<Value>),
    NavigationView(Arc<Value>),
    TopicPreference(Arc<Value>),
    DirectConversation(Arc<Value>),
    UserGroup(Arc<Value>),
    ChannelFolder(Arc<Value>),
    Stream(Arc<Value>),
    Settings(Arc<Value>),
    AlertWords(Arc<Value>),
    MutedUsers(Arc<Value>),
    UserStatus(Arc<Value>),
    RealmMetadata(Arc<Value>),
    RealmUser(Arc<Value>),
    Realm(Arc<Value>),
    RegistrationState(Arc<Value>),
    ChannelSubscription(Arc<Value>),
    Presence(Arc<Value>),
    Typing(Arc<Value>),
}

#[derive(Clone, Copy)]
enum PresenceFormat {
    Legacy,
    Slim,
    Simplified,
}

impl PresenceFormat {
    fn event(self, id: i64, payload: &Value) -> Value {
        if matches!(self, Self::Simplified) {
            return json!({
                "id": id, "type": "presence",
                "presences": {(payload["user_id"].to_string()): payload["modern_presence"]},
            });
        }
        let mut event = json!({
            "id": id, "type": "presence", "user_id": payload["user_id"],
            "server_timestamp": payload["server_timestamp"], "presence": payload["legacy_presence"],
        });
        if matches!(self, Self::Legacy) {
            event["email"] = payload["email"].clone();
        }
        event
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ScheduledChange {
    Add,
    Update,
    Remove,
}

fn public_message_edit(event: &Value) -> Value {
    let mut fields = serde_json::Map::new();
    for key in [
        "user_id",
        "rendering_only",
        "message_id",
        "message_ids",
        "edit_timestamp",
        "stream_name",
        "stream_id",
        "new_stream_id",
        "propagate_mode",
        "orig_subject",
        "subject",
        "topic_links",
        "orig_content",
        "orig_rendered_content",
        "content",
        "rendered_content",
        "is_me_message",
    ] {
        if let Some(value) = event.get(key) {
            fields.insert(key.into(), value.clone());
        }
    }
    Value::Object(fields)
}

fn accepts_stream_event(event: &Value, archived_channels: bool) -> bool {
    if event["op"] == "update" && event["property"] == "is_archived" {
        return archived_channels;
    }
    let archive_marker = match event["op"].as_str() {
        Some("create") => "for_unarchiving",
        Some("delete") => "for_archiving",
        _ => return true,
    };
    !archived_channels || event[archive_marker] != true
}

fn accepts_group_event(event: &Value, include_deactivated: bool) -> bool {
    match event["op"].as_str() {
        Some("remove") => !include_deactivated,
        Some("add") => !include_deactivated || event["for_reactivation"].as_bool() != Some(true),
        Some("update") if event["data"].get("deactivated").is_some() => include_deactivated,
        Some("update") if event["data"].get("name").is_some() => {
            include_deactivated || event["deactivated"].as_bool() != Some(true)
        }
        _ => true,
    }
}

fn scheduled_changes(kind: JobKind, event: &Value) -> Vec<Notice> {
    match event["op"].as_str() {
        Some("add") => event[kind.collection()]
            .as_array()
            .into_iter()
            .flatten()
            .take(EVENT_LIMIT + 1)
            .filter_map(|job| job[kind.id_field()].as_i64())
            .map(|id| Notice::Scheduled(kind, ScheduledChange::Add, id))
            .collect(),
        Some("update") => event[kind.event_field()][kind.id_field()]
            .as_i64()
            .map(|id| Notice::Scheduled(kind, ScheduledChange::Update, id))
            .into_iter()
            .collect(),
        Some("remove") => event[kind.id_field()]
            .as_i64()
            .map(|id| Notice::Scheduled(kind, ScheduledChange::Remove, id))
            .into_iter()
            .collect(),
        _ => Vec::new(),
    }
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
    pub(in crate::http) fn load(path: &Path, missed_email: bool) -> io::Result<Self> {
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
            missed_email,
            queues: Arc::default(),
        })
    }

    fn register(&self, owner: Owner, subscription: Subscription) -> Option<String> {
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
                subscription,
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
    ) -> Result<(Subscription, Vec<Item>), QueueError> {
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
                    return Ok((queue.subscription, queue.pending.iter().cloned().collect()));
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
        let Some(users) = notice["users"].as_array() else {
            return;
        };
        let changes: Vec<_> = match event["type"].as_str() {
            Some("message") => event["message"]
                .as_i64()
                .map(|id| Notice::Message(id, None))
                .into_iter()
                .collect(),
            Some("update_message") => event["message_id"]
                .as_i64()
                .map(|id| Notice::Update(id, Arc::new(public_message_edit(event))))
                .into_iter()
                .collect(),
            Some("url_embed_data") => vec![Notice::UrlEmbedData(Arc::new(event.clone()))],
            Some("delete_message") => {
                let Some(ids) = event["message_ids"].as_array() else {
                    return;
                };
                let details = Arc::new(json!({
                    "message_type": event["message_type"],
                    "stream_id": event["stream_id"],
                    "topic": event["topic"],
                }));
                ids.iter()
                    .filter_map(Value::as_i64)
                    .take(EVENT_LIMIT + 1)
                    .map(|id| Notice::Delete(id, Arc::clone(&details)))
                    .collect()
            }
            Some("reaction" | "submessage") => event["message_id"]
                .as_i64()
                .map(|id| {
                    let payload = Arc::new(event.clone());
                    if event["type"] == "reaction" {
                        Notice::Reaction(id, payload)
                    } else {
                        Notice::Submessage(id, payload)
                    }
                })
                .into_iter()
                .collect(),
            Some("scheduled_messages") => scheduled_changes(JobKind::Message, event),
            Some("update_message_flags") => vec![Notice::Flags(Arc::new(event.clone()))],
            Some("reminders") => scheduled_changes(JobKind::Reminder, event),
            Some("saved_snippets") => vec![Notice::SavedSnippets(Arc::new(event.clone()))],
            Some("drafts") => vec![Notice::Drafts(Arc::new(event.clone()))],
            Some("navigation_view") => vec![Notice::NavigationView(Arc::new(event.clone()))],
            Some("user_group") => vec![Notice::UserGroup(Arc::new(event.clone()))],
            Some("channel_folder") => vec![Notice::ChannelFolder(Arc::new(event.clone()))],
            Some("stream") => vec![Notice::Stream(Arc::new(event.clone()))],
            Some("alert_words") => vec![Notice::AlertWords(Arc::new(event.clone()))],
            Some("muted_users") => vec![Notice::MutedUsers(Arc::new(event.clone()))],
            Some("user_status") => vec![Notice::UserStatus(Arc::new(event.clone()))],
            Some("realm_user") => vec![Notice::RealmUser(Arc::new(event.clone()))],
            Some("realm") => vec![Notice::Realm(Arc::new(event.clone()))],
            Some(
                "custom_profile_fields"
                | "device"
                | "default_stream_groups"
                | "onboarding_steps"
                | "realm_bot",
            ) => {
                vec![Notice::RegistrationState(Arc::new(event.clone()))]
            }
            Some(kind)
                if event["value"].is_boolean()
                    && CallProvider::ALL
                        .iter()
                        .any(|provider| kind == provider.credential_event()) =>
            {
                vec![Notice::RegistrationState(Arc::new(event.clone()))]
            }
            Some("realm_domains" | "realm_linkifiers" | "realm_playgrounds") => {
                vec![Notice::RealmMetadata(Arc::new(event.clone()))]
            }
            Some("subscription" | "default_streams") => {
                vec![Notice::ChannelSubscription(Arc::new(event.clone()))]
            }
            Some("user_settings" | "realm_user_settings_defaults") => {
                vec![Notice::Settings(Arc::new(event.clone()))]
            }
            Some("direct_message_conversation") => {
                vec![Notice::DirectConversation(Arc::new(event.clone()))]
            }
            Some("user_topic" | "muted_topics") => {
                vec![Notice::TopicPreference(Arc::new(event.clone()))]
            }
            Some("presence") if event["user_id"].is_i64() => {
                vec![Notice::Presence(Arc::new(event.clone()))]
            }
            Some("typing") => vec![Notice::Typing(Arc::new(event.clone()))],
            _ => return,
        };
        let recipients: HashSet<_> = users
            .iter()
            // Message sends include per-user flags. Other publishers send user IDs.
            .filter_map(|user| i32::try_from(user.as_i64().or_else(|| user["id"].as_i64())?).ok())
            .collect();
        let mut queues = self.queues.lock().expect("event registry lock");
        queues.retain(|queue_id, queue| {
            if queue.touched.elapsed() >= IDLE_TIMEOUT {
                return false;
            }
            if !recipients.contains(&queue.owner.user) {
                return true;
            }
            for change in &changes {
                let wanted = match change {
                    Notice::Message(id, _) => {
                        queue.subscription.messages
                            && !queue.pending.iter().any(|item| {
                                matches!(&item.notice, Some(Notice::Message(pending_id, _)) if pending_id == id)
                            })
                    }
                    Notice::Update(..) => queue.subscription.updates,
                    Notice::UrlEmbedData(_) => queue.subscription.url_embed_data,
                    Notice::Delete(..) => queue.subscription.deletes,
                    Notice::Reaction(..) => queue.subscription.reactions,
                    Notice::Submessage(..) => queue.subscription.submessages,
                    Notice::Flags(_) => queue.subscription.flags,
                    Notice::Scheduled(JobKind::Message, _, _) => {
                        queue.subscription.scheduled_messages
                    }
                    Notice::Scheduled(JobKind::Reminder, _, _) => queue.subscription.reminders,
                    Notice::SavedSnippets(_) => queue.subscription.saved_snippets,
                    Notice::Drafts(_) => queue.subscription.drafts,
                    Notice::NavigationView(_) => queue.subscription.navigation_view,
                    Notice::DirectConversation(_) => queue.subscription.direct_conversation,
                    Notice::UserGroup(event) => {
                        queue.subscription.user_group
                            && accepts_group_event(
                                event,
                                queue.subscription.include_deactivated_groups,
                            )
                    }
                    Notice::ChannelFolder(_) => queue.subscription.channel_folder,
                    Notice::Stream(event) => {
                        queue.subscription.stream
                            && accepts_stream_event(event, queue.subscription.include_archived_channels)
                    }
                    Notice::AlertWords(_) => queue.subscription.alert_words,
                    Notice::MutedUsers(_) => queue.subscription.muted_users,
                    Notice::UserStatus(_) => queue.subscription.user_status,
                    Notice::Realm(_) => queue.subscription.realm,
                    Notice::RealmUser(event) => {
                        queue.subscription.realm_user
                            && !(queue.subscription.incomplete_users
                                && event["inaccessible_user"] == true)
                    }
                    Notice::RegistrationState(event) => match event["type"].as_str() {
                        Some("custom_profile_fields") => queue.subscription.custom_profile_fields,
                        Some("device") => queue.subscription.device,
                        Some("onboarding_steps") => queue.subscription.onboarding,
                        Some("realm_bot") => queue.subscription.realm_bot,
                        Some("default_stream_groups") => queue.subscription.default_stream_groups,
                        Some(kind) => CallProvider::ALL
                            .into_iter()
                            .zip(queue.subscription.call_credentials)
                            .any(|(provider, active)| active && kind == provider.credential_event()),
                        None => false,
                    },
                    Notice::RealmMetadata(event) => match event["type"].as_str() {
                        Some("realm_domains") => queue.subscription.realm_domains,
                        Some("realm_linkifiers") => {
                            queue.subscription.realm_linkifiers
                                && queue.subscription.linkifier_url_template
                        }
                        Some("realm_playgrounds") => queue.subscription.realm_playgrounds,
                        _ => false,
                    },
                    Notice::ChannelSubscription(event) => {
                        if event["type"] == "default_streams" {
                            queue.subscription.default_channels
                        } else {
                            queue.subscription.channel_subscription
                        }
                    }
                    Notice::Settings(event) => {
                        if event["type"] == "user_settings" {
                            queue.subscription.user_settings
                        } else {
                            queue.subscription.realm_defaults
                        }
                    }
                    Notice::TopicPreference(event) => {
                        if event["type"] == "user_topic" {
                            queue.subscription.user_topic
                        } else {
                            queue.subscription.muted_topics && !queue.subscription.user_topic
                        }
                    }
                    Notice::Presence(_) => queue.subscription.presence.is_some(),
                    Notice::Typing(event) => {
                        queue.subscription.typing
                            && (event.get("stream_id").is_none()
                                || queue.subscription.stream_typing_notifications)
                    }
                };
                if !wanted {
                    continue;
                }
                if queue.pending.len() >= EVENT_LIMIT {
                    return false;
                }
                let published = match change {
                    Notice::Message(id, _)
                        if event["sender_queue_id"].as_str() == Some(queue_id)
                            && event["message_dict"]["sender_id"].as_i64()
                                == Some(i64::from(queue.owner.user)) =>
                    {
                        Notice::Message(*id, event["local_id"].as_str().map(Arc::from))
                    }
                    _ => change.clone(),
                };
                queue.push(Some(published));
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
        Action::Register => {
            register_queue(
                &state,
                events,
                &database,
                owner,
                &form,
                browser,
                headers
                    .get(header::USER_AGENT)
                    .and_then(|value| value.to_str().ok()),
            )
            .await
        }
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

pub(super) async fn authenticate_upload(
    state: &UserReads,
    headers: &HeaderMap,
    browser: bool,
) -> Result<(i32, i32), ApiError> {
    if browser && state.sessions.is_none() {
        return Err(ApiError::MissingAuthentication);
    }
    let (_, owner, _) = authenticate(state, headers, browser).await?;
    Ok((owner.user, owner.realm))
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
    runtime: &UserReads,
    events: &NativeEvents,
    database: &tokio_postgres::Client,
    owner: Owner,
    form: &Form,
    browser: bool,
    user_agent: Option<&str>,
) -> Result<Value, QueueError> {
    let presence_policy = runtime.presence_writes.as_ref();
    let parse_list = |field| {
        form.value(field)
            .and_then(|value| serde_json::from_str::<Vec<String>>(value).ok())
    };
    let fetch = form
        .value("fetch_event_types")
        .map(|_| parse_list("fetch_event_types").ok_or_else(unsupported))
        .transpose()?;
    let types = match form.value("event_types") {
        Some(_) => parse_list("event_types").ok_or_else(unsupported)?,
        None if browser => {
            let fetch = fetch.as_ref().ok_or_else(unsupported)?;
            let mut types: Vec<String> = fetch
                .iter()
                .map(|kind| match kind.as_str() {
                    "navigation_views" => "navigation_view",
                    "realm_user_groups" => "user_group",
                    "channel_folders" => "channel_folder",
                    "recent_private_conversations" => "direct_message_conversation",
                    other => other,
                })
                .map(str::to_owned)
                .collect();
            // Web clients use fetch_event_types to limit the snapshot while
            // relying on the available live event types for the whole app.
            types.extend(
                [
                    "update_message",
                    "url_embed_data",
                    "delete_message",
                    "reaction",
                    "submessage",
                    "typing",
                    "stream",
                ]
                .map(str::to_owned),
            );
            types
        }
        None => return Err(unsupported()),
    };
    let snapshot = fetch.unwrap_or_else(|| types.clone());
    let mut fields = vec![
        "client",
        "apply_markdown",
        "event_types",
        "fetch_event_types",
        "client_capabilities",
        "client_gravatar",
        "include_subscribers",
    ];
    if browser {
        fields.push("csrfmiddlewaretoken");
    }
    if presence_policy.is_some() {
        fields.extend(["slim_presence", "presence_history_limit_days"]);
    }
    let messages = types.iter().any(|kind| kind == "message");
    let updates = types.iter().any(|kind| kind == "update_message");
    let url_embed_data = types.iter().any(|kind| kind == "url_embed_data");
    let deletes = types.iter().any(|kind| kind == "delete_message");
    let reactions = types.iter().any(|kind| kind == "reaction");
    let submessages = types.iter().any(|kind| kind == "submessage");
    let stream = types.iter().any(|kind| kind == "stream");
    let flags = types.iter().any(|kind| kind == "update_message_flags");
    let starred = types.iter().any(|kind| kind == "starred_messages");
    let scheduled_messages = types.iter().any(|kind| kind == "scheduled_messages");
    let reminders = types.iter().any(|kind| kind == "reminders");
    let saved_snippets = types.iter().any(|kind| kind == "saved_snippets");
    let drafts = types.iter().any(|kind| kind == "drafts");
    let navigation_view = types.iter().any(|kind| kind == "navigation_view");
    let user_topic = types.iter().any(|kind| kind == "user_topic");
    let muted_topics = types.iter().any(|kind| kind == "muted_topics");
    let user_group = types.iter().any(|kind| kind == "user_group");
    let channel_folder = types.iter().any(|kind| kind == "channel_folder");
    let user_settings = types.iter().any(|kind| kind == "user_settings");
    let alert_words = types.iter().any(|kind| kind == "alert_words");
    let muted_users = types.iter().any(|kind| kind == "muted_users");
    let user_status = types.iter().any(|kind| kind == "user_status");
    let realm_user = types.iter().any(|kind| kind == "realm_user");
    let realm = types.iter().any(|kind| kind == "realm");
    let realm_domains = types.iter().any(|kind| kind == "realm_domains");
    let realm_linkifiers = types.iter().any(|kind| kind == "realm_linkifiers");
    let realm_playgrounds = types.iter().any(|kind| kind == "realm_playgrounds");
    let channel_subscription = types.iter().any(|kind| kind == "subscription");
    let default_channels = types.iter().any(|kind| kind == "default_streams");
    let realm_defaults = types
        .iter()
        .any(|kind| kind == "realm_user_settings_defaults");
    let direct_conversation = types
        .iter()
        .any(|kind| kind == "direct_message_conversation");
    let presence = presence_policy.is_some() && types.iter().any(|kind| kind == "presence");
    let typing = types.iter().any(|kind| kind == "typing");
    if !(messages
        || updates
        || url_embed_data
        || deletes
        || reactions
        || submessages
        || stream
        || flags
        || starred
        || scheduled_messages
        || reminders
        || saved_snippets
        || drafts
        || navigation_view
        || user_topic
        || muted_topics
        || direct_conversation
        || user_group
        || channel_folder
        || user_settings
        || alert_words
        || muted_users
        || user_status
        || realm_domains
        || realm_linkifiers
        || realm_playgrounds
        || realm_user
        || realm
        || types.iter().any(|kind| {
            CallProvider::ALL
                .iter()
                .any(|provider| kind == provider.credential_event())
        })
        || types.iter().chain(&snapshot).any(|kind| {
            additional_registration_state::supports(kind)
                || browser_registration_state::supports(kind)
        })
        || snapshot.iter().any(|kind| kind == "realm_filters")
        || channel_subscription
        || default_channels
        || realm_defaults
        || types
            .iter()
            .any(|kind| matches!(kind.as_str(), "realm_user_groups" | "channel_folders"))
        || types
            .iter()
            .any(|kind| kind == "recent_private_conversations")
        || presence
        || typing)
        || types.iter().any(|kind| match kind.as_str() {
            "message"
            | "heartbeat"
            | "scheduled_messages"
            | "reminders"
            | "saved_snippets"
            | "drafts"
            | "navigation_view"
            | "typing"
            | "update_message_flags"
            | "starred_messages" => false,
            "presence" => presence_policy.is_none(),
            "user_topic"
            | "muted_topics"
            | "recent_private_conversations"
            | "direct_message_conversation" => false,
            "update_message" | "url_embed_data" | "delete_message" | "reaction" | "submessage"
            | "stream" => false,
            "user_group" | "realm_user_groups" | "channel_folder" | "channel_folders" => false,
            "user_settings" | "realm_user_settings_defaults" => false,
            "alert_words" => false,
            "subscription" | "default_streams" | "muted_users" | "user_status" => false,
            "realm_domains" | "realm_linkifiers" | "realm_filters" | "realm_playgrounds" => false,
            "realm_user" | "realm" => false,
            extra
                if additional_registration_state::supports(extra)
                    || browser_registration_state::supports(extra)
                    || CallProvider::ALL
                        .iter()
                        .any(|provider| extra == provider.credential_event()) =>
            {
                false
            }
            _ => true,
        })
        || snapshot.iter().any(|kind| match kind.as_str() {
            "message"
            | "alert_words"
            | "scheduled_messages"
            | "reminders"
            | "saved_snippets"
            | "drafts"
            | "navigation_views"
            | "typing"
            | "heartbeat"
            | "navigation_view"
            | "starred_messages"
            | "update_message_flags" => false,
            "presence" => presence_policy.is_none(),
            "user_topic"
            | "muted_topics"
            | "recent_private_conversations"
            | "direct_message_conversation" => false,
            "update_message" | "url_embed_data" | "delete_message" | "reaction" | "submessage"
            | "stream" => false,
            "user_group" | "realm_user_groups" | "channel_folder" | "channel_folders" => false,
            "user_settings" | "realm_user_settings_defaults" => false,
            "subscription" | "default_streams" | "muted_users" | "user_status" => false,
            "realm_domains" | "realm_linkifiers" | "realm_filters" | "realm_playgrounds" => false,
            "realm_user" | "realm" => false,
            extra
                if additional_registration_state::supports(extra)
                    || browser_registration_state::supports(extra)
                    || CallProvider::ALL
                        .iter()
                        .any(|provider| extra == provider.credential_event()) =>
            {
                false
            }
            _ => true,
        })
        || !form.ignored_parameters(&fields).is_empty()
    {
        return Err(unsupported());
    }
    let rendered = form
        .json_bool("apply_markdown")
        .map_err(|_| unsupported())?
        .unwrap_or(false);
    let capabilities = match form.value("client_capabilities") {
        Some(raw) => {
            serde_json::from_str::<HashMap<String, bool>>(raw).map_err(|_| unsupported())?
        }
        None => HashMap::new(),
    };
    let slim = form
        .json_bool("slim_presence")
        .map_err(|_| unsupported())?
        .unwrap_or(false);
    let simplified = capabilities.get("simplified_presence_events") == Some(&true);
    let history_days = form
        .value("presence_history_limit_days")
        .map(serde_json::from_str::<i32>)
        .transpose()
        .map_err(|_| unsupported())?;
    if history_days.is_some_and(|days| !(-100_000..=100_000).contains(&days)) {
        return Err(unsupported());
    }
    let presence_snapshot = presence_policy
        .filter(|_| snapshot.iter().any(|kind| kind == "presence"))
        .map(|policy| {
            (
                policy,
                realm_presence::Selection {
                    slim: slim || simplified,
                    cursor: None,
                    history_days,
                },
            )
        });
    let roster = match form.value("include_subscribers").unwrap_or("false") {
        "false" => OwnRoster::Omit,
        "true" => OwnRoster::Full,
        "partial" => OwnRoster::Partial {
            min_channel_size: runtime.own_subscription_threshold.ok_or_else(unsupported)?,
        },
        _ => return Err(unsupported()),
    };
    let subscription = Subscription {
        rendered,
        messages,
        updates,
        url_embed_data,
        deletes,
        reactions,
        submessages,
        flags,
        scheduled_messages,
        reminders,
        saved_snippets,
        drafts,
        navigation_view,
        user_topic,
        muted_topics,
        direct_conversation,
        user_group,
        include_deactivated_groups: capabilities.get("include_deactivated_groups") == Some(&true),
        channel_folder,
        stream,
        user_settings,
        alert_words,
        muted_users,
        user_status,
        realm_domains,
        realm_linkifiers,
        realm_playgrounds,
        realm_user,
        realm_bot: types.iter().any(|kind| kind == "realm_bot"),
        realm,
        onboarding: types.iter().any(|kind| kind == "onboarding_steps"),
        custom_profile_fields: types.iter().any(|kind| kind == "custom_profile_fields"),
        pronouns: event_register::supports_pronouns(user_agent).unwrap_or(true),
        device: types.iter().any(|kind| kind == "device"),
        default_stream_groups: types.iter().any(|kind| kind == "default_stream_groups"),
        call_credentials: CallProvider::ALL.map(|provider| {
            types
                .iter()
                .any(|kind| kind == "video_calls" || kind == provider.credential_event())
        }),
        incomplete_users: capabilities.get("user_list_incomplete") == Some(&true),
        client_gravatar: form
            .json_bool("client_gravatar")
            .map_err(|_| unsupported())?
            .unwrap_or(false),
        linkifier_url_template: capabilities.get("linkifier_url_template") == Some(&true),
        realm_defaults,
        channel_subscription,
        default_channels,
        subscription_roster: snapshot
            .iter()
            .any(|kind| kind == "subscription")
            .then_some(roster),
        include_archived_channels: capabilities.get("archived_channels") == Some(&true),
        notification_settings_null: capabilities.get("notification_settings_null") == Some(&true),
        presence: presence.then_some(if simplified {
            PresenceFormat::Simplified
        } else if slim {
            PresenceFormat::Slim
        } else {
            PresenceFormat::Legacy
        }),
        typing,
        stream_typing_notifications: capabilities.get("stream_typing_notifications") == Some(&true),
        empty_topic_name: capabilities.get("empty_topic_name") == Some(&true),
    };
    let unread = if snapshot.iter().any(|kind| kind == "message")
        && snapshot.iter().any(|kind| kind == "update_message_flags")
    {
        Some(
            runtime
                .channel_topics_lowercase
                .as_deref()
                .ok_or_else(unsupported)?,
        )
    } else {
        None
    };
    let profile = if snapshot
        .iter()
        .any(|kind| matches!(kind.as_str(), "user_settings" | "realm_user"))
    {
        Some(
            runtime
                .own_profile_rehearsal
                .as_deref()
                .ok_or_else(unsupported)?,
        )
    } else {
        None
    };
    let realm = if snapshot.iter().any(|kind| kind == "realm") {
        let messaging = runtime.scheduled_writes.as_ref().ok_or_else(unsupported)?;
        let origin = messaging
            .realm_urls
            .get(&owner.realm)
            .ok_or_else(unsupported)?;
        Some((origin.as_str(), messaging.max_message_length))
    } else {
        None
    };
    catch_up_account(runtime, database, owner).await?;
    let queue_id = events.register(owner, subscription).ok_or_else(|| {
        failure(
            StatusCode::TOO_MANY_REQUESTS,
            "RATE_LIMIT_HIT",
            "Too many active event queues",
        )
    })?;
    // Queue messages before reading the initial state so a concurrent send
    // can still be fetched from the initial cursor.
    let state = initial_snapshot(
        database,
        owner,
        &snapshot,
        presence_snapshot,
        unread,
        subscription,
        SnapshotConfig {
            profile,
            external_host: &runtime.external_host,
            locales: &runtime.locales,
            realm,
            onboarding: runtime.onboarding_write_policy.as_deref(),
            video_calls: runtime.video_call_policy.as_deref(),
            embedded_bots: runtime
                .bot_create_policy
                .as_ref()
                .is_some_and(|policy| policy.supports_embedded_bots()),
            emoji_url_base: runtime
                .emoji_url_base
                .as_deref()
                .unwrap_or("/user_uploads/"),
        },
    )
    .await;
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
    state["event_queue_longpoll_timeout_seconds"] = 90.into();
    Ok(state)
}

async fn catch_up_account(
    runtime: &UserReads,
    database: &tokio_postgres::Client,
    owner: Owner,
) -> Result<(), QueueError> {
    static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
    let Some(cache) = runtime.realm_settings_cache.as_deref() else {
        return Ok(());
    };
    let unavailable = || {
        failure(
            StatusCode::SERVICE_UNAVAILABLE,
            "SERVICE_UNAVAILABLE",
            "Account message history is temporarily unavailable",
        )
    };
    let idle: bool = database
        .query_one(
            "SELECT EXISTS (SELECT 1 FROM zulip.zerver_userprofile
         WHERE id=$1 AND realm_id=$2 AND is_active AND long_term_idle)",
            &[&owner.user, &owner.realm],
        )
        .await
        .map_err(|_| unavailable())?
        .try_get(0)
        .map_err(|_| unavailable())?;
    if !idle {
        return Ok(());
    }
    let _slot = SLOTS.try_acquire().map_err(|_| unavailable())?;
    let mut writer = runtime
        .database
        .independent_client()
        .await
        .map_err(|_| unavailable())?;
    crate::soft_reactivation_worker::catch_up(&mut writer, cache, owner.user)
        .await
        .map_err(|error| {
            eprintln!("Could not reactivate native user {}: {error}", owner.user);
            unavailable()
        })
}

struct SnapshotConfig<'a> {
    profile: Option<&'a ProfileReadRehearsal>,
    external_host: &'a str,
    locales: &'a Locales,
    realm: Option<(&'a str, usize)>,
    onboarding: Option<&'a super::onboarding_write::Policy>,
    emoji_url_base: &'a str,
    video_calls: Option<&'a video_call_create::Policy>,
    embedded_bots: bool,
}

async fn initial_snapshot(
    database: &tokio_postgres::Client,
    owner: Owner,
    types: &[String],
    presence: Option<(&PresenceWritePolicy, realm_presence::Selection)>,
    unread: Option<&UnicodeLowercase>,
    subscription: Subscription,
    runtime: SnapshotConfig<'_>,
) -> Result<Value, ApiError> {
    let empty_topic_name = subscription.empty_topic_name;
    let mut state = json!({});
    let SnapshotConfig {
        profile,
        external_host,
        locales,
        realm,
        onboarding,
        emoji_url_base,
        video_calls,
        embedded_bots,
    } = runtime;
    if let Some((origin, max_message_length)) = realm {
        realm_registration_snapshot::add(
            &mut state,
            database,
            owner.realm,
            origin,
            max_message_length,
        )
        .await?;
        if let Some(policy) = video_calls {
            for provider in policy.configured_providers() {
                let (key, id) = provider.registration();
                state["realm_available_video_chat_providers"][key] =
                    json!({"name":provider.name(), "id":id});
            }
        }
    }
    browser_registration_state::add(
        &mut state,
        database,
        (owner.user, owner.realm),
        types,
        onboarding,
        emoji_url_base,
    )
    .await?;
    if embedded_bots && state.get("realm_embedded_bots").is_some() {
        state["realm_embedded_bots"] = json!([
            {"name": "helloworld", "config": {}},
            {"name": "followup", "config": {"stream": "followup"}},
            {"name": "giphy", "config": {"key": ""}},
            {"name": "virtual_fs", "config": {}},
        ]);
    }
    additional_registration_state::add(
        &mut state,
        database,
        (owner.user, owner.realm),
        types,
        locales,
        subscription.pronouns,
    )
    .await?;
    realm_metadata_snapshot::add(
        &mut state,
        database,
        owner.realm,
        types,
        subscription.linkifier_url_template,
    )
    .await?;
    if types.iter().any(|kind| kind == "message") {
        state["max_message_id"] = event_register::max_message_id(database, owner.user)
            .await?
            .into();
    }
    if let Some(lowercase) = unread {
        state["unread_msgs"] = message_unread_details::snapshot(
            database,
            owner.user,
            owner.realm,
            lowercase,
            empty_topic_name,
        )
        .await?;
    }
    if types.iter().any(|kind| kind == "starred_messages") {
        state["starred_messages"] =
            json!(message_unread_details::starred(database, owner.user).await?);
    }
    if types.iter().any(|kind| kind == "alert_words") {
        state["alert_words"] = json!(alert_words::list(database, owner.user).await?);
    }
    if types.iter().any(|kind| kind == "user_status") {
        state["user_status"] =
            user_status_read::snapshot(database, owner.user, owner.realm).await?;
    }
    if types.iter().any(|kind| kind == "muted_users") {
        state["muted_users"] = muted_user_write::list(database, owner.user).await?;
    }
    if types.iter().any(|kind| kind == "saved_snippets") {
        state["saved_snippets"] = json!(saved_snippets::list(database, owner.user).await?);
    }
    if types.iter().any(|kind| kind == "drafts") {
        state["drafts"] = json!(drafts::recent(database, owner.user).await?);
    }
    if types.iter().any(|kind| kind == "navigation_views") {
        state["navigation_views"] = json!(navigation_views::list(database, owner.user).await?);
    }
    if types.iter().any(|kind| kind == "user_topic") {
        let mut topics = user_topics::list(database, owner.user).await?;
        if !empty_topic_name {
            for topic in &mut topics {
                legacy_topic_name(topic, "topic_name");
            }
        }
        state["user_topics"] = json!(topics);
    } else if types.iter().any(|kind| kind == "muted_topics") {
        state["muted_topics"] = json!(user_topics::muted_topics(database, owner.user).await?);
    }
    if types
        .iter()
        .any(|kind| kind == "recent_private_conversations")
    {
        state["recent_private_conversations"] = json!(dm_pin::recent(database, owner.user).await?);
    }
    if types.iter().any(|kind| kind == "realm_user_groups") {
        let groups = load_user_group_listing(
            database,
            owner.realm,
            subscription.include_deactivated_groups,
        )
        .await
        .map_err(ApiError::database_unavailable)?;
        state["realm_user_groups"] = json!(groups);
    }
    if types.iter().any(|kind| kind == "channel_folders") {
        state["channel_folders"] = json!(channel_folders::list(database, owner.realm, true).await?);
    }
    if let Some(roster) = subscription.subscription_roster {
        let lists = channel_details::subscription_snapshot(
            database,
            owner.user,
            owner.realm,
            roster,
            subscription.include_archived_channels,
            subscription.notification_settings_null,
        )
        .await
        .map_err(ApiError::database_unavailable)?;
        let Value::Object(lists) =
            serde_json::to_value(lists).map_err(ApiError::database_unavailable)?
        else {
            return Err(ApiError::DatabaseUnavailable);
        };
        state
            .as_object_mut()
            .expect("initial state object")
            .extend(lists);
    }
    if types.iter().any(|kind| kind == "default_streams") {
        state["realm_default_streams"] =
            json!(channel_details::default_channel_ids(database, owner.user, owner.realm).await?);
    }
    if let Some(profile) = profile {
        if types.iter().any(|kind| kind == "user_settings") {
            state["user_settings"] =
                settings_snapshot::personal(database, owner.user, owner.realm, &profile.aliases)
                    .await?;
        }
        if types.iter().any(|kind| kind == "realm_user") {
            user_directory_snapshot::add(
                &mut state,
                database,
                owner.user,
                owner.realm,
                user_directory_snapshot::DirectoryProfile {
                    profile,
                    client_gravatar: subscription.client_gravatar,
                    incomplete_users: subscription.incomplete_users,
                    external_host,
                },
            )
            .await?;
        }
    }
    if types
        .iter()
        .any(|kind| kind == "realm_user_settings_defaults")
    {
        state["realm_user_settings_defaults"] =
            settings_snapshot::defaults(database, owner.realm).await?;
    }
    if let Some((policy, selection)) = presence {
        let timing = realm_presence::Timing::now(policy.legacy_offset_seconds)
            .ok_or(ApiError::DatabaseUnavailable)?;
        let outcome = realm_presence::poll(
            database,
            owner.user,
            owner.realm,
            policy.visibility_limits,
            &timing,
            selection,
        )
        .await?;
        let realm_presence::ReadOutcome::Present(payload) = outcome else {
            return Err(ApiError::DatabaseUnavailable);
        };
        let payload = json!(payload);
        for field in ["presences", "server_timestamp", "presence_last_update_id"] {
            state[field] = payload[field].clone();
        }
    }
    for kind in [JobKind::Message, JobKind::Reminder] {
        if types.iter().any(|requested| requested == kind.collection()) {
            state[kind.collection()] =
                json!(scheduled_messages::list(database, owner.user, owner.realm, kind).await?);
        }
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

fn legacy_topic_name(payload: &mut Value, field: &str) {
    if payload[field].as_str() == Some("") {
        payload[field] = "general chat".into();
    }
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
    let (subscription, items) = events.poll(owner, id, through, blocking).await?;
    let avatars = state
        .own_profile_rehearsal
        .as_deref()
        .or(state.peer_profile_rehearsal.as_deref());
    let mut output = Vec::with_capacity(items.len());
    for item in items {
        let mut event = json!({"id":item.id,"type":"heartbeat"});
        if let Some(notice) = item.notice {
            let message = match notice {
                Notice::Message(id, _) | Notice::Update(id, _) => id,
                Notice::Delete(id, details) => {
                    // The notice carries the original conversation because the
                    // message and its receipts have already been archived.
                    let mut deleted = json!({
                        "id": item.id, "type": "delete_message", "message_ids": [id],
                        "message_type": details["message_type"],
                    });
                    if details["message_type"] == "stream" {
                        deleted["stream_id"] = details["stream_id"].clone();
                        deleted["topic"] = details["topic"].clone();
                        if !subscription.empty_topic_name {
                            legacy_topic_name(&mut deleted, "topic");
                        }
                    }
                    output.push(deleted);
                    continue;
                }
                Notice::Reaction(id, payload) | Notice::Submessage(id, payload) => {
                    if message_access::is_visible(database, owner.user, owner.realm, id)
                        .await
                        .map_err(|_| {
                            failure(
                                StatusCode::SERVICE_UNAVAILABLE,
                                "SERVICE_UNAVAILABLE",
                                "Message lookup failed",
                            )
                        })?
                    {
                        event = payload.as_ref().clone();
                        event["id"] = item.id.into();
                    }
                    output.push(event);
                    continue;
                }
                Notice::Scheduled(kind, change, id) => {
                    if change == ScheduledChange::Remove {
                        event = kind.removed_event(id);
                        event["id"] = item.id.into();
                    } else if let Some(job) =
                        scheduled_messages::pending_job(database, owner.user, owner.realm, id, kind)
                            .await
                            .map_err(|_| {
                                failure(
                                    StatusCode::SERVICE_UNAVAILABLE,
                                    "SERVICE_UNAVAILABLE",
                                    "Scheduled message lookup failed",
                                )
                            })?
                    {
                        event = match change {
                            ScheduledChange::Add => json!({
                                "id": item.id, "type": kind.collection(),
                                "op": "add", (kind.collection()): [job],
                            }),
                            ScheduledChange::Update => json!({
                                "id": item.id, "type": kind.collection(),
                                "op": "update", (kind.event_field()): job,
                            }),
                            ScheduledChange::Remove => unreachable!("removals have no job lookup"),
                        };
                    }
                    output.push(event);
                    continue;
                }
                Notice::Presence(payload) => {
                    if let Some(format) = subscription.presence {
                        output.push(format.event(item.id, &payload));
                    }
                    continue;
                }
                Notice::SavedSnippets(payload)
                | Notice::Drafts(payload)
                | Notice::UrlEmbedData(payload)
                | Notice::NavigationView(payload)
                | Notice::TopicPreference(payload)
                | Notice::DirectConversation(payload)
                | Notice::ChannelFolder(payload)
                | Notice::Settings(payload)
                | Notice::AlertWords(payload)
                | Notice::MutedUsers(payload)
                | Notice::UserStatus(payload)
                | Notice::RealmMetadata(payload)
                | Notice::RealmUser(payload)
                | Notice::Realm(payload)
                | Notice::RegistrationState(payload)
                | Notice::ChannelSubscription(payload)
                | Notice::Flags(payload)
                | Notice::Typing(payload) => {
                    let mut event = payload.as_ref().clone();
                    if !subscription.pronouns && event["type"] == "custom_profile_fields" {
                        additional_registration_state::downgrade_pronouns(&mut event["fields"]);
                    }
                    if !subscription.empty_topic_name {
                        if event["type"] == "typing" {
                            legacy_topic_name(&mut event, "topic");
                        } else if event["type"] == "user_topic" {
                            legacy_topic_name(&mut event, "topic_name");
                        }
                        if let Some(details) = event
                            .get_mut("message_details")
                            .and_then(Value::as_object_mut)
                        {
                            for detail in details.values_mut() {
                                if detail["type"] == "stream" {
                                    legacy_topic_name(detail, "topic");
                                }
                            }
                        }
                    }
                    event["id"] = item.id.into();
                    output.push(event);
                    continue;
                }
                Notice::Stream(payload) => {
                    let mut event = payload
                        .as_object()
                        .expect("received stream event object")
                        .clone();
                    event.remove("for_archiving");
                    event.remove("for_unarchiving");
                    event.insert("id".into(), item.id.into());
                    output.push(Value::Object(event));
                    continue;
                }
                Notice::UserGroup(payload) => {
                    let mut event = payload.as_object().expect("received event object").clone();
                    if event.get("op").and_then(Value::as_str) == Some("add") {
                        event.remove("for_reactivation");
                    }
                    if payload["op"] == "update" && payload["data"].get("name").is_some() {
                        event.remove("deactivated");
                    }
                    event.insert("id".into(), item.id.into());
                    output.push(Value::Object(event));
                    continue;
                }
            };
            let selection = read_message::Selection::for_row(message, subscription.rendered, false);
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
                    Notice::Message(_, local_id) => {
                        let mut event =
                            json!({"id":item.id,"type":"message","message":message,"flags":flags});
                        if let Some(local_id) = local_id {
                            event["local_message_id"] = local_id.as_ref().into();
                        }
                        event
                    }
                    Notice::Update(_, details) => {
                        let mut event = details.as_ref().clone();
                        event["id"] = item.id.into();
                        event["type"] = "update_message".into();
                        event["flags"] = flags;
                        event["message"] = message;
                        if !subscription.empty_topic_name {
                            legacy_topic_name(&mut event, "orig_subject");
                            legacy_topic_name(&mut event, "subject");
                        }
                        event
                    }
                    Notice::Delete(..) => unreachable!("deletions do not read archived messages"),
                    Notice::Scheduled(_, _, _) => {
                        unreachable!("scheduled events have their own lookup")
                    }
                    Notice::SavedSnippets(_)
                    | Notice::Drafts(_)
                    | Notice::UrlEmbedData(_)
                    | Notice::NavigationView(_)
                    | Notice::Presence(_)
                    | Notice::Flags(_)
                    | Notice::Reaction(..)
                    | Notice::Submessage(..)
                    | Notice::TopicPreference(_)
                    | Notice::DirectConversation(_)
                    | Notice::ChannelFolder(_)
                    | Notice::Stream(_)
                    | Notice::Settings(_)
                    | Notice::AlertWords(_)
                    | Notice::MutedUsers(_)
                    | Notice::UserStatus(_)
                    | Notice::RealmMetadata(_)
                    | Notice::RealmUser(_)
                    | Notice::Realm(_)
                    | Notice::RegistrationState(_)
                    | Notice::ChannelSubscription(_)
                    | Notice::UserGroup(_)
                    | Notice::Typing(_) => {
                        unreachable!("these events use the published payload")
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
    if events.missed_email
        && let Some((message, recipients)) = crate::native_missed_mail::due_recipients(&notice)
        && !recipients.is_empty()
    {
        let Ok(mut writer) = state.database.writer().await else {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        };
        if let Err(error) =
            crate::native_missed_mail::schedule(&mut writer, message, recipients).await
        {
            eprintln!(
                "Could not schedule native missed-message email for message {message}: {error}"
            );
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        }
    }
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
            missed_email: false,
            queues: Arc::default(),
        };
        let sender = Owner { realm: 1, user: 2 };
        let other_user = Owner { realm: 1, user: 3 };
        let other_realm = Owner { realm: 2, user: 2 };
        let queue = registry
            .register(
                sender,
                Subscription {
                    messages: true,
                    ..Subscription::default()
                },
            )
            .unwrap();
        let other = registry
            .register(
                other_user,
                Subscription {
                    messages: true,
                    updates: true,
                    deletes: true,
                    ..Subscription::default()
                },
            )
            .unwrap();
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
            assert!(items[0].notice == Some(Notice::Message(42, None)));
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
        assert!(matches!(edits[0].notice, Some(Notice::Update(42, _))));

        registry.accept(
            &json!({"event":{"type":"delete_message","message_ids":[42,43]},"users":[2,3]}),
        );
        assert!(
            registry
                .poll(sender, &queue, 0, false)
                .await
                .unwrap()
                .1
                .is_empty()
        );
        let (_, deletes) = registry.poll(other_user, &other, 0, false).await.unwrap();
        assert_eq!(deletes.len(), 2);
        assert!(matches!(deletes[0].notice, Some(Notice::Delete(42, _))));
        assert!(matches!(deletes[1].notice, Some(Notice::Delete(43, _))));
    }

    #[tokio::test]
    async fn queues_scheduled_changes_only_for_subscribed_recipients() {
        let registry = NativeEvents {
            secret: "".into(),
            missed_email: false,
            queues: Arc::default(),
        };
        let owner = Owner { realm: 1, user: 2 };
        let peer = Owner { realm: 1, user: 3 };
        let owner_queue = registry
            .register(
                owner,
                Subscription {
                    scheduled_messages: true,
                    ..Subscription::default()
                },
            )
            .unwrap();
        let peer_queue = registry
            .register(
                peer,
                Subscription {
                    scheduled_messages: true,
                    ..Subscription::default()
                },
            )
            .unwrap();
        let reminder_queue = registry
            .register(
                owner,
                Subscription {
                    reminders: true,
                    ..Subscription::default()
                },
            )
            .unwrap();
        registry.accept(&json!({"event": {"type": "message", "message": 23}, "users": [2]}));
        registry.accept(&json!({"event": {
            "type": "scheduled_messages", "op": "add",
            "scheduled_messages": [{"scheduled_message_id": 41}],
        }, "users": [2]}));
        registry.accept(&json!({"event": {
            "type": "scheduled_messages", "op": "update",
            "scheduled_message": {"scheduled_message_id": 41},
        }, "users": [2]}));
        registry.accept(&json!({"event": {
            "type": "scheduled_messages", "op": "remove", "scheduled_message_id": 41,
        }, "users": [2]}));
        registry.accept(&json!({"event": {
            "type": "reminders", "op": "remove", "reminder_id": 41,
        }, "users": [2]}));
        let (_, events) = registry.poll(owner, &owner_queue, -1, false).await.unwrap();
        assert_eq!(events.len(), 3);
        assert!(
            events[0].notice
                == Some(Notice::Scheduled(
                    JobKind::Message,
                    ScheduledChange::Add,
                    41
                ))
        );
        assert!(
            events[1].notice
                == Some(Notice::Scheduled(
                    JobKind::Message,
                    ScheduledChange::Update,
                    41
                ))
        );
        assert!(
            events[2].notice
                == Some(Notice::Scheduled(
                    JobKind::Message,
                    ScheduledChange::Remove,
                    41
                ))
        );
        let (_, reminders) = registry
            .poll(owner, &reminder_queue, -1, false)
            .await
            .unwrap();
        assert_eq!(reminders.len(), 1);
        assert!(
            reminders[0].notice
                == Some(Notice::Scheduled(
                    JobKind::Reminder,
                    ScheduledChange::Remove,
                    41
                ))
        );
        let (_, peer_events) = registry.poll(peer, &peer_queue, -1, false).await.unwrap();
        assert!(peer_events.is_empty());
    }

    #[tokio::test]
    async fn typing_notifications_are_only_queued_for_the_published_audience() {
        let registry = NativeEvents {
            secret: "".into(),
            missed_email: false,
            queues: Arc::default(),
        };
        let target = Owner { realm: 1, user: 2 };
        let peer = Owner { realm: 1, user: 3 };
        let subscription = Subscription {
            typing: true,
            ..Subscription::default()
        };
        let target_queue = registry.register(target, subscription).unwrap();
        let peer_queue = registry.register(peer, subscription).unwrap();
        let event = json!({
            "type": "typing", "op": "start", "message_type": "direct",
            "sender": {"email": "sender@example.test", "user_id": 1},
            "recipients": [
                {"email": "sender@example.test", "user_id": 1},
                {"email": "target@example.test", "user_id": 2}
            ]
        });
        registry.accept(&json!({"event": event, "users": [2]}));

        let (_, target_events) = registry
            .poll(target, &target_queue, -1, false)
            .await
            .unwrap();
        assert_eq!(target_events.len(), 1);
        assert!(target_events[0].notice == Some(Notice::Typing(Arc::new(event))));
        let (_, peer_events) = registry.poll(peer, &peer_queue, -1, false).await.unwrap();
        assert!(peer_events.is_empty());
    }
}
