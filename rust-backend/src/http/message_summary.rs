use std::{fs, io, path::Path, process::Stdio, sync::Arc, time::Duration};

use axum::{
    http::{StatusCode, Uri},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::{Child, Command},
    sync::Mutex,
};
use tokio_postgres::{Client, Error, Transaction};

use crate::{
    outbound_post::{PostOptions, SUMMARY_MAX_RESPONSE_BYTES, post},
    summary_request,
};

use super::message_fetch_read::{SummaryMessage, SummarySelection};

pub(super) const PATH: &str = "/api/v1/messages/summary";
pub(super) const SESSION_PATH: &str = "/json/messages/summary";
pub(super) const FIELDS: &[&str] = &["client", "narrow"];

const CREDITS: &str = "ai_credit_usage::day";
const MAX_RENDERED_FRAME: usize = 64 * 1024 * 1024;

#[derive(Deserialize)]
pub struct Settings {
    pub base_url: String,
    pub model: String,
    pub parameters: Map<String, Value>,
    pub ca_bundle: String,
    pub input_cost: i64,
    pub output_cost: i64,
    pub monthly_cost: Option<f64>,
    #[serde(default)]
    pub render_command: Vec<String>,
}

enum Renderer {
    Native,
    Process(Box<Mutex<Option<Child>>>),
}

pub struct Policy {
    settings: Settings,
    endpoint: String,
    authorization: String,
    renderer: Renderer,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NativePolicy {
    settings: Settings,
    api_key: String,
}

pub(super) enum Access {
    Allowed {
        sender_visibility_group: Option<i64>,
    },
    Denied,
    LimitReached,
    Delegate,
}

pub(super) enum Preparation {
    Delegate,
    Reject(&'static str),
    Request(SummarySelection, Vec<SummaryMessage>),
}

pub(super) struct Completion {
    pub credits: i64,
    pub content: Option<String>,
}

#[derive(Deserialize)]
struct ProviderResponse {
    usage: Usage,
    choices: Vec<Choice>,
}

#[derive(Deserialize)]
struct Usage {
    prompt_tokens: i64,
    completion_tokens: i64,
}

#[derive(Deserialize)]
struct Choice {
    message: ChoiceMessage,
}

#[derive(Deserialize)]
struct ChoiceMessage {
    content: Option<String>,
}

impl Policy {
    pub fn new(settings: Settings, api_key: String) -> Result<Self, &'static str> {
        if settings.render_command.first().is_none_or(String::is_empty) {
            return Err("Missing summary renderer command");
        }
        Self::configure(
            settings,
            api_key,
            Renderer::Process(Box::new(Mutex::new(None))),
        )
    }

    pub fn native_from_file(path: &Path) -> io::Result<Self> {
        let NativePolicy { settings, api_key } = serde_json::from_slice(&fs::read(path)?)?;
        if !settings.render_command.is_empty() {
            return Err(io::Error::other(
                "Native message summaries use the built-in renderer",
            ));
        }
        Self::configure(settings, api_key, Renderer::Native).map_err(io::Error::other)
    }

    pub(super) fn uses_native_renderer(&self) -> bool {
        matches!(self.renderer, Renderer::Native)
    }

    fn configure(
        settings: Settings,
        api_key: String,
        renderer: Renderer,
    ) -> Result<Self, &'static str> {
        let url: Uri = settings
            .base_url
            .parse()
            .map_err(|_| "Invalid summary provider URL")?;
        if !matches!(
            (url.scheme_str(), url.host()),
            (Some("https"), Some(_)) | (Some("http"), Some("127.0.0.1" | "[::1]" | "localhost"))
        ) || url.query().is_some()
            || url
                .authority()
                .is_some_and(|host| host.as_str().contains('@'))
            || settings.base_url.contains('#')
        {
            return Err("Invalid summary provider URL");
        }
        if api_key.is_empty()
            || api_key.bytes().any(|byte| !byte.is_ascii_graphic())
            || settings.model.is_empty()
            || settings.ca_bundle.is_empty()
            || settings.input_cost < 0
            || settings.output_cost < 0
            || settings
                .monthly_cost
                .is_some_and(|cost| !cost.is_finite() || !(0.0..=9_000_000.0).contains(&cost))
            || settings.parameters.contains_key("model")
            || settings.parameters.contains_key("messages")
            || settings
                .parameters
                .get("stream")
                .is_some_and(|v| v != false)
        {
            return Err("Invalid summary provider configuration");
        }
        Ok(Self {
            endpoint: format!(
                "{}/chat/completions",
                settings.base_url.trim_end_matches('/')
            ),
            authorization: format!("Bearer {api_key}"),
            settings,
            renderer,
        })
    }

    pub(super) async fn access(
        &self,
        transaction: &Transaction<'_>,
        user: i32,
        realm: i32,
    ) -> Result<Access, Error> {
        let row = transaction.query_one(
            "WITH RECURSIVE groups(id) AS (
                SELECT user_group_id FROM zulip.zerver_usergroupmembership WHERE user_profile_id = $1
                UNION
                SELECT membership.supergroup_id FROM zulip.zerver_groupgroupmembership AS membership
                JOIN groups ON membership.subgroup_id = groups.id
             )
             SELECT u.role = 600, EXISTS (
                 SELECT 1 FROM groups WHERE id = r.can_summarize_topics_group_id
             ), r.can_access_all_users_group_id
             FROM zulip.zerver_userprofile AS u JOIN zulip.zerver_realm AS r ON r.id = u.realm_id
             WHERE u.id = $1 AND r.id = $2 AND u.is_active AND NOT r.deactivated",
            &[&user, &realm],
        ).await?;
        if !row.try_get::<_, bool>(1)? {
            return Ok(Access::Denied);
        }
        let guest: bool = row.try_get(0)?;
        if guest && !self.uses_native_renderer() {
            return Ok(Access::Delegate);
        }
        let sender_visibility_group = if guest { Some(row.try_get(2)?) } else { None };
        if let Some(limit) = self.settings.monthly_cost {
            let threshold = (limit * 1_000_000_000.0).ceil() as i64;
            let exhausted: bool = transaction
                .query_one(
                    "WITH month AS (
                     SELECT date_trunc('month', CURRENT_TIMESTAMP AT TIME ZONE 'UTC') AS start
                 )
                 SELECT COALESCE(sum(value), 0) >= $3::bigint
                 FROM zulip.analytics_usercount CROSS JOIN month
                 WHERE user_id = $1 AND property = $2
                   AND end_time > (month.start AT TIME ZONE 'UTC')
                   AND end_time <= ((month.start + INTERVAL '1 month') AT TIME ZONE 'UTC')",
                    &[&user, &CREDITS, &threshold],
                )
                .await?
                .try_get(0)?;
            if exhausted {
                return Ok(Access::LimitReached);
            }
        }
        Ok(Access::Allowed {
            sender_visibility_group,
        })
    }

    pub(super) async fn complete(
        self: &Arc<Self>,
        selection: &SummarySelection,
        messages: Vec<SummaryMessage>,
    ) -> Option<Completion> {
        let (channel, topic) = selection.prompt_context();
        let (intro, instructions) = summary_request::prompt(messages.len() as i64, channel, topic);
        let conversation = serde_json::to_string(&messages).expect("summary messages serialize");
        let mut payload = self.settings.parameters.clone();
        payload.insert("model".into(), json!(self.settings.model));
        payload.insert(
            "messages".into(),
            json!([
                {"content": intro, "role": "system"},
                {"content": conversation, "role": "user"},
                {"content": instructions, "role": "user"},
            ]),
        );
        let body = serde_json::to_vec(&payload).expect("summary request serializes");
        let policy = Arc::clone(self);
        let response = tokio::task::spawn_blocking(move || policy.send(&body))
            .await
            .ok()??;
        if response.usage.prompt_tokens < 0 || response.usage.completion_tokens < 0 {
            return None;
        }
        let credits = summary_request::credits(
            response.usage.prompt_tokens,
            response.usage.completion_tokens,
            self.settings.input_cost,
            self.settings.output_cost,
        )?;
        Some(Completion {
            credits,
            content: response
                .choices
                .into_iter()
                .next()
                .and_then(|choice| choice.message.content),
        })
    }

    fn send(&self, body: &[u8]) -> Option<ProviderResponse> {
        for attempt in 0..=2 {
            let headers = vec![
                ("Authorization".into(), self.authorization.clone()),
                ("Content-Type".into(), "application/json".into()),
                ("Accept".into(), "application/json".into()),
            ];
            let result = post(
                &self.endpoint,
                body,
                headers,
                PostOptions {
                    ca_bundle: &self.settings.ca_bundle,
                    proxy: None,
                    connect_timeout: Some(Duration::from_secs(5)),
                    deadline: Some(Duration::from_secs(600)),
                    idle_timeout: None,
                    response_limit: Some(SUMMARY_MAX_RESPONSE_BYTES),
                    decode_compression: true,
                },
                || true,
            );
            let retry_after = match result {
                Ok(response) if (200..300).contains(&response.status) => {
                    return serde_json::from_slice(&response.body).ok();
                }
                Ok(response) => {
                    let header = |name| {
                        response
                            .headers
                            .iter()
                            .find(|(key, _)| key.eq_ignore_ascii_case(name))
                            .map(|(_, value)| value.as_slice())
                    };
                    let retry = match header(b"x-should-retry") {
                        Some(b"true") => true,
                        Some(b"false") => false,
                        _ => matches!(response.status, 408 | 409 | 429 | 500..=599),
                    };
                    if !retry {
                        return None;
                    }
                    let seconds =
                        |value: &[u8]| std::str::from_utf8(value).ok()?.parse::<f64>().ok();
                    header(b"retry-after-ms")
                        .and_then(seconds)
                        .map(|ms| ms / 1_000.0)
                        .or_else(|| {
                            header(b"retry-after").and_then(|value| {
                                seconds(value).or_else(|| {
                                    let date =
                                        httpdate::parse_http_date(std::str::from_utf8(value).ok()?)
                                            .ok()?;
                                    Some(
                                        date.duration_since(std::time::SystemTime::now())
                                            .ok()?
                                            .as_secs_f64(),
                                    )
                                })
                            })
                        })
                        .filter(|seconds| *seconds > 0.0 && *seconds <= 60.0)
                }
                Err(error)
                    if error.is_couldnt_connect()
                        || error.is_couldnt_resolve_host()
                        || error.is_operation_timedout()
                        || error.is_recv_error()
                        || error.is_send_error() =>
                {
                    None
                }
                Err(_) => return None,
            };
            if attempt < 2 {
                std::thread::sleep(Duration::from_secs_f64(
                    retry_after.unwrap_or(0.5 * (1 << attempt) as f64),
                ));
            }
        }
        None
    }

    pub(super) async fn render(self: &Arc<Self>, realm: i32, content: String) -> Option<String> {
        let policy = Arc::clone(self);
        tokio::spawn(async move {
            // Finish reading the reply even if the HTTP client disconnects.
            let Renderer::Process(renderer) = &policy.renderer else {
                return None;
            };
            let mut worker = tokio::time::timeout(Duration::from_secs(30), renderer.lock())
                .await
                .ok()?;
            if worker
                .as_mut()
                .is_some_and(|child| !matches!(child.try_wait(), Ok(None)))
            {
                *worker = None;
            }
            if worker.is_none() {
                let (program, args) = policy.settings.render_command.split_first()?;
                *worker = Some(
                    Command::new(program)
                        .args(args)
                        .env_remove("ZULIP_RUST_SUMMARY_API_KEY")
                        .stdin(Stdio::piped())
                        .stdout(Stdio::piped())
                        .kill_on_drop(true)
                        .spawn()
                        .ok()?,
                );
            }
            let payload = serde_json::to_vec(&json!({"realm_id": realm, "content": content}))
                .expect("render request serializes");
            let child = worker.as_mut().expect("renderer started");
            let rendered = tokio::time::timeout(Duration::from_secs(30), render(child, payload))
                .await
                .ok()
                .flatten();
            if rendered.is_none() {
                *worker = None;
            }
            rendered
        })
        .await
        .ok()?
    }
}

async fn render(child: &mut Child, payload: Vec<u8>) -> Option<String> {
    let input = child.stdin.as_mut()?;
    input
        .write_u32(u32::try_from(payload.len()).ok()?)
        .await
        .ok()?;
    input.write_all(&payload).await.ok()?;
    input.flush().await.ok()?;
    let output = child.stdout.as_mut()?;
    let length = output.read_u32().await.ok()? as usize;
    if length > MAX_RENDERED_FRAME {
        return None;
    }
    let mut buffer = vec![0; length];
    output.read_exact(&mut buffer).await.ok()?;
    serde_json::from_slice(&buffer).ok()
}

pub(super) async fn record_credits(
    database: &Client,
    user: i32,
    realm: i32,
    credits: i64,
) -> Result<(), Error> {
    if credits != 0 {
        database
            .execute(
                "WITH time AS (SELECT CURRENT_TIMESTAMP AS ts), bucket AS (
                 SELECT date_trunc('day', ts AT TIME ZONE 'UTC') AS floor, ts FROM time
             )
             INSERT INTO zulip.analytics_usercount AS counts
                 (user_id, realm_id, property, subgroup, end_time, value)
             SELECT $1, $2, $3, NULL,
                    CASE WHEN (floor AT TIME ZONE 'UTC') = ts THEN ts
                         ELSE ((floor + INTERVAL '1 day') AT TIME ZONE 'UTC') END,
                    $4
             FROM bucket
             ON CONFLICT (user_id, property, end_time) WHERE subgroup IS NULL
             DO UPDATE SET value = counts.value + EXCLUDED.value",
                &[&user, &realm, &CREDITS, &credits],
            )
            .await?;
    }
    Ok(())
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let location = if browser {
        "@zulip_django_message_summary_web"
    } else {
        "@zulip_django_message_summary_api"
    };
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", location)],
    )
        .into_response()
}
