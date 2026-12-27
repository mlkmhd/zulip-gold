use std::{
    collections::{HashMap, HashSet},
    io,
    path::Path,
    sync::Arc,
    time::Duration,
};

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use curl::easy::{Easy, List};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use tokio_postgres::{Client, Error};

use super::{
    alert_words,
    form::Form,
    saved_snippets,
    scheduled_messages::{self, JobKind},
};

pub(super) const PATH: &str = "/api/v1/register";
pub(super) const SESSION_PATH: &str = "/json/register";
pub(super) const FIELDS: &[&str] = &[
    "client",
    "all_public_streams",
    "apply_markdown",
    "client_capabilities",
    "client_gravatar",
    "event_types",
    "fetch_event_types",
    "include_subscribers",
    "narrow",
    "idle_queue_timeout",
    "presence_history_limit_days",
    "slim_presence",
];

pub(super) async fn max_message_id(database: &Client, user: i32) -> Result<i32, Error> {
    let id: Option<i32> = database
        .query_one(
            "SELECT (SELECT message_id FROM zulip.zerver_usermessage
             WHERE user_profile_id = $1 ORDER BY message_id DESC LIMIT 1)",
            &[&user],
        )
        .await?
        .try_get(0)?;
    Ok(id.unwrap_or(-1))
}

const TORNADO_CAPABILITIES: &[&str] = &[
    "bulk_message_deletion",
    "stream_typing_notifications",
    "linkifier_url_template",
    "user_list_incomplete",
    "include_deactivated_groups",
    "archived_channels",
    "empty_topic_name",
    "simplified_presence_events",
    "individual_emoji_changes",
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    shared_secret: String,
    default_port: u16,
    #[serde(default)]
    realm_ports: HashMap<i32, Vec<u16>>,
    zulip_version: String,
    zulip_feature_level: u32,
    zulip_merge_base: Option<String>,
}

impl Policy {
    pub fn from_file(path: &Path) -> io::Result<Self> {
        let policy: Self = serde_json::from_slice(&std::fs::read(path)?)?;
        if policy.default_port == 0
            || policy.shared_secret.is_empty()
            || policy.zulip_version.is_empty()
            || policy
                .realm_ports
                .iter()
                .any(|(realm, ports)| *realm <= 0 || ports.is_empty() || ports.contains(&0))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid event registration policy",
            ));
        }
        Ok(policy)
    }

    fn port(&self, realm: i32, user: i32) -> u16 {
        self.realm_ports
            .get(&realm)
            .map_or(self.default_port, |ports| {
                ports[user as usize % ports.len()]
            })
    }
}

pub(super) struct Input {
    future: Option<Vec<String>>,
    types: HashSet<String>,
    apply_markdown: bool,
    pronouns_field_type_supported: bool,
    client_gravatar: bool,
    slim_presence: bool,
    idle_queue_timeout: Option<Value>,
    all_public_streams: Option<bool>,
    capabilities: HashMap<String, bool>,
}

impl Input {
    pub fn from_form(form: &Form, user_agent: Option<&str>) -> Option<Self> {
        if form.value("method").is_some()
            || form.value("narrow").is_some_and(|text| {
                serde_json::from_str::<Option<Vec<Value>>>(text)
                    .map_or(true, |terms| terms.is_some_and(|terms| !terms.is_empty()))
            })
            || form
                .value("include_subscribers")
                .is_some_and(|s| !matches!(s, "false" | "true" | "partial"))
            || form
                .value("presence_history_limit_days")
                .is_some_and(|text| serde_json::from_str::<Option<i32>>(text).is_err())
        {
            return None;
        }
        let read_types = |field: &str| -> Option<Option<Vec<String>>> {
            form.value(field)
                .map_or(Some(None), |value| serde_json::from_str(value).ok())
        };
        let future = read_types("event_types")?;
        let types = read_types("fetch_event_types")?.or_else(|| future.clone())?;
        if types.iter().any(|kind| {
            !matches!(
                kind.as_str(),
                "message"
                    | "alert_words"
                    | "saved_snippets"
                    | "scheduled_messages"
                    | "reminders"
                    | "heartbeat"
                    | "typing"
            )
        }) {
            return None;
        }
        let capabilities = match form.value("client_capabilities") {
            Some(raw) => {
                let flags = serde_json::from_str::<HashMap<String, bool>>(raw).ok()?;
                if !flags.contains_key("notification_settings_null") {
                    return None;
                }
                flags
            }
            None => HashMap::new(),
        };
        let idle_queue_timeout = form
            .value("idle_queue_timeout")
            .map_or(Some(None), |text| {
                serde_json::from_str::<Option<Value>>(text).ok()
            })?;
        if idle_queue_timeout.as_ref().is_some_and(|timeout| {
            timeout.as_str() != Some("mobile")
                && !timeout
                    .as_u64()
                    .is_some_and(|n| n > 0 && n <= i32::MAX as u64)
        }) {
            return None;
        }
        let all_public_streams = form.json_bool("all_public_streams").ok()?;
        if all_public_streams == Some(true) {
            return None;
        }
        let gravatar = form.value("client_gravatar").map_or(Some(None), |raw| {
            serde_json::from_str::<Option<bool>>(raw).ok()
        })?;
        Some(Self {
            future,
            types: types.into_iter().collect(),
            apply_markdown: form.json_bool("apply_markdown").ok()?.unwrap_or(false),
            pronouns_field_type_supported: supports_pronouns(user_agent)?,
            client_gravatar: gravatar.unwrap_or(true),
            slim_presence: form.json_bool("slim_presence").ok()?.unwrap_or(false),
            idle_queue_timeout,
            all_public_streams,
            capabilities,
        })
    }

    pub async fn supported(&self, database: &Client, user: i32, realm: i32) -> Result<bool, Error> {
        let Some(row) = database
            .query_opt(
                "SELECT NOT long_term_idle AND default_events_register_stream_id IS NULL
                    AND NOT coalesce($3::boolean, default_all_public_streams)
             FROM zulip.zerver_userprofile WHERE id=$1 AND realm_id=$2 AND is_active",
                &[&user, &realm, &self.all_public_streams],
            )
            .await?
        else {
            return Ok(false);
        };
        row.try_get(0)
    }

    pub async fn register(
        &self,
        database: &Client,
        policy: &Arc<Policy>,
        (user, realm): (i32, i32),
        client: &str,
    ) -> Result<Map<String, Value>, Box<dyn std::error::Error + Send + Sync>> {
        let port = policy.port(realm, user);
        let mut fields = vec![
            ("apply_markdown", self.apply_markdown.to_string()),
            ("client_gravatar", self.client_gravatar.to_string()),
            ("slim_presence", self.slim_presence.to_string()),
            ("all_public_streams", "false".to_owned()),
            ("user_client", client.to_owned()),
            ("narrow", "[]".to_owned()),
            (
                "pronouns_field_type_supported",
                self.pronouns_field_type_supported.to_string(),
            ),
        ];
        for name in TORNADO_CAPABILITIES {
            fields.push((
                name,
                self.capabilities
                    .get(*name)
                    .copied()
                    .unwrap_or_default()
                    .to_string(),
            ));
        }
        if let Some(types) = &self.future {
            fields.push(("event_types", serde_json::to_string(types)?));
        }
        if let Some(timeout) = &self.idle_queue_timeout {
            fields.push(("idle_queue_timeout", timeout.to_string()));
        }
        let queue = request(port, user, policy, fields).await?;
        let id = queue
            .get("queue_id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .ok_or("missing Tornado queue ID")?;
        let idle = queue
            .get("idle_queue_timeout_secs")
            .and_then(Value::as_u64)
            .ok_or("missing Tornado queue timeout")?;
        let mut state = Map::from_iter([
            ("queue_id".to_owned(), id.into()),
            ("idle_queue_timeout_secs".to_owned(), idle.into()),
            (
                "zulip_version".to_owned(),
                policy.zulip_version.clone().into(),
            ),
            (
                "zulip_feature_level".to_owned(),
                policy.zulip_feature_level.into(),
            ),
            (
                "zulip_merge_base".to_owned(),
                json!(policy.zulip_merge_base),
            ),
        ]);
        for kind in &self.types {
            let (field, data) = match kind.as_str() {
                "message" => (
                    "max_message_id",
                    max_message_id(database, user).await?.into(),
                ),
                "alert_words" => (
                    "alert_words",
                    json!(alert_words::list(database, user).await?),
                ),
                "saved_snippets" => (
                    "saved_snippets",
                    json!(saved_snippets::list(database, user).await?),
                ),
                "scheduled_messages" => (
                    "scheduled_messages",
                    json!(scheduled_messages::list(database, user, realm, JobKind::Message).await?),
                ),
                "reminders" => (
                    "reminders",
                    json!(
                        scheduled_messages::list(database, user, realm, JobKind::Reminder).await?
                    ),
                ),
                _ => continue,
            };
            state.insert(field.into(), data);
        }
        let actual = request(
            port,
            user,
            policy,
            vec![
                ("queue_id", id.to_owned()),
                ("last_event_id", "-1".to_owned()),
            ],
        )
        .await?;
        let events = actual
            .get("events")
            .and_then(Value::as_array)
            .ok_or("missing Tornado events")?;
        let mut cursor = -1;
        for event in events {
            cursor = event
                .get("id")
                .and_then(Value::as_i64)
                .ok_or("missing event cursor")?;
            let kind = event
                .get("type")
                .and_then(Value::as_str)
                .ok_or("missing event type")?;
            if self.types.contains(kind) {
                replay(&mut state, kind, event).ok_or("unexpected event during registration")?;
            }
        }
        state.insert("last_event_id".into(), cursor.into());
        Ok(state)
    }
}

pub(super) fn supports_pronouns(user_agent: Option<&str>) -> Option<bool> {
    let Some(user_agent) = user_agent else {
        return Some(true);
    };
    let Some(parts) = crate::user_agent::parse(user_agent) else {
        return (!user_agent.starts_with("ZulipMobile")).then_some(true);
    };
    if &parts["name"] != "ZulipMobile" {
        return Some(true);
    }
    let version = parts.name("version")?.as_str();
    crate::user_agent::numeric_version_lt(version, "27.192").map(|older| !older)
}

fn replay(state: &mut Map<String, Value>, kind: &str, event: &Value) -> Option<()> {
    match kind {
        "message" => {
            let last = state.get_mut("max_message_id")?;
            *last = last
                .as_i64()?
                .max(event.pointer("/message/id")?.as_i64()?)
                .into();
        }
        "alert_words" => {
            state.insert(kind.into(), event.get(kind)?.as_array()?.clone().into());
        }
        "saved_snippets" => {
            let rows = state.get_mut(kind)?.as_array_mut()?;
            match event.get("op")?.as_str()? {
                "add" => rows.push(event.get("saved_snippet")?.clone()),
                "update" => {
                    let updated = event.get("saved_snippet")?;
                    let id = updated.get("id")?;
                    if let Some(row) = rows.iter_mut().find(|row| row.get("id") == Some(id)) {
                        *row = updated.clone();
                    }
                }
                "remove" => {
                    let id = event.get("saved_snippet_id")?;
                    if let Some(index) = rows.iter().position(|row| row.get("id") == Some(id)) {
                        rows.remove(index);
                    }
                }
                _ => return None,
            }
        }
        "scheduled_messages" | "reminders" => {
            let rows = state.get_mut(kind)?.as_array_mut()?;
            let id_key = if kind == "reminders" {
                "reminder_id"
            } else {
                "scheduled_message_id"
            };
            match event.get("op")?.as_str()? {
                "add" => {
                    let [row] = event.get(kind)?.as_array()?.as_slice() else {
                        return None;
                    };
                    rows.push(row.clone());
                }
                "update" if kind == "scheduled_messages" => {
                    let updated = event.get("scheduled_message")?;
                    let id = updated.get(id_key)?;
                    if let Some(row) = rows.iter_mut().find(|row| row.get(id_key) == Some(id)) {
                        *row = updated.clone();
                    }
                }
                "remove" => {
                    let id = event.get(id_key)?;
                    if let Some(index) = rows.iter().position(|row| row.get(id_key) == Some(id)) {
                        rows.remove(index);
                    }
                }
                _ => return None,
            }
            rows.sort_by_key(|row| {
                row.get("scheduled_delivery_timestamp")
                    .and_then(Value::as_i64)
            });
        }
        "heartbeat" | "typing" => {}
        _ => return None,
    }
    Some(())
}

async fn request(
    port: u16,
    user: i32,
    policy: &Arc<Policy>,
    fields: Vec<(&'static str, String)>,
) -> Result<Value, Box<dyn std::error::Error + Send + Sync>> {
    let policy = Arc::clone(policy);
    tokio::task::spawn_blocking(move || {
        let mut fields = fields;
        fields.extend([
            ("user_profile_id", user.to_string()),
            ("dont_block", "true".into()),
            ("secret", policy.shared_secret.clone()),
            ("client", "internal".into()),
        ]);
        let encoded = form_urlencoded::Serializer::new(String::new())
            .extend_pairs(fields)
            .finish();
        let mut client = Easy::new();
        client.url(&format!("http://127.0.0.1:{port}/api/v1/events/internal"))?;
        client.proxy("")?;
        client.timeout(Duration::from_secs(5))?;
        let mut headers = List::new();
        headers.append("Content-Type: application/x-www-form-urlencoded")?;
        client.http_headers(headers)?;
        client.post_fields_copy(encoded.as_bytes())?;
        client.max_filesize(8 * 1024 * 1024)?;
        let mut data = Vec::new();
        {
            let mut transfer = client.transfer();
            transfer.write_function(|bytes| {
                if data.len() + bytes.len() > 8 * 1024 * 1024 {
                    return Ok(0);
                }
                data.extend_from_slice(bytes);
                Ok(bytes.len())
            })?;
            transfer.perform()?;
        }
        if client.response_code()? != 200 {
            return Err("Tornado rejected event registration".into());
        }
        Ok(serde_json::from_slice(&data)?)
    })
    .await?
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let target = if browser {
        "@zulip_django_event_register_web"
    } else {
        "@zulip_django_event_register_api"
    };
    (StatusCode::NOT_IMPLEMENTED, [("x-accel-redirect", target)]).into_response()
}
