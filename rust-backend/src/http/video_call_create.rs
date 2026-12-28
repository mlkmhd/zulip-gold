use std::{fmt::Write, io, path::Path, time::Duration};

use axum::{
    http::{StatusCode, Uri},
    response::{IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use curl::easy::{Easy, List};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{form::Form, locale::Locales};

const MAX_RESPONSE_BYTES: usize = 1024 * 1024;
const NEXTCLOUD_ROOM_LIMIT: usize = 255;

#[derive(Clone, Copy)]
pub(super) enum Provider {
    Nextcloud,
    ConstructorGroups,
}

impl Provider {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Nextcloud => "Nextcloud Talk",
            Self::ConstructorGroups => "Constructor Groups",
        }
    }

    pub(super) fn registration(self) -> (&'static str, i16) {
        match self {
            Self::ConstructorGroups => ("constructor_groups", 6),
            Self::Nextcloud => ("nextcloud_talk", 7),
        }
    }

    pub(super) fn activity_name(self) -> &'static str {
        match self {
            Self::Nextcloud => "create_nextcloud_talk_url",
            Self::ConstructorGroups => "make_constructor_groups_video_call",
        }
    }
}

pub(super) enum Input {
    Nextcloud(String),
    ConstructorGroups,
}

impl Input {
    pub(super) fn from_form(provider: Provider, form: &Form) -> Option<Self> {
        if form.value("method").is_some() {
            return None;
        }
        match provider {
            Provider::Nextcloud => {
                let room = form.value("room_name")?;
                (!room.contains('\0')).then(|| Self::Nextcloud(room.to_owned()))
            }
            Provider::ConstructorGroups => Some(Self::ConstructorGroups),
        }
    }

    pub(super) fn fields(&self) -> &'static [&'static str] {
        match self {
            Self::Nextcloud(_) => &["client", "room_name"],
            Self::ConstructorGroups => &["client"],
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    proxy: Option<String>,
    nextcloud: Option<Nextcloud>,
    constructor_groups: Option<ConstructorGroups>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Nextcloud {
    server: String,
    username: String,
    password: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ConstructorGroups {
    server: String,
    access_key: String,
    secret_key: String,
}

impl Policy {
    pub fn from_file(path: &Path) -> io::Result<Self> {
        let config: Self = serde_json::from_slice(&std::fs::read(path)?)?;
        if config
            .proxy
            .as_ref()
            .is_some_and(|url| origin(url).is_none())
            || config.nextcloud.as_ref().is_some_and(|provider| {
                origin(&provider.server).is_none()
                    || provider.username.contains(':')
                    || provider.username.contains('\0')
                    || provider.password.contains('\0')
            })
            || config.constructor_groups.as_ref().is_some_and(|provider| {
                origin(&provider.server).is_none()
                    || provider.access_key.is_empty()
                    || provider
                        .access_key
                        .bytes()
                        .any(|byte| !byte.is_ascii_graphic() || byte == b'|')
            })
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid video call configuration",
            ));
        }
        Ok(config)
    }

    pub(super) fn configured_providers(&self) -> impl Iterator<Item = Provider> {
        [
            self.constructor_groups
                .as_ref()
                .map(|_| Provider::ConstructorGroups),
            self.nextcloud.as_ref().map(|_| Provider::Nextcloud),
        ]
        .into_iter()
        .flatten()
    }

    pub(super) fn call(
        &self,
        input: &Input,
        (user, realm): (i32, i32),
        profile: Option<(&str, &str)>,
        (locales, language): (&Locales, &str),
    ) -> Result<Request, Failure> {
        let proxy = self.proxy.clone();
        match input {
            Input::Nextcloud(name) => {
                let settings = self.nextcloud.as_ref().ok_or(Failure::NotConfigured)?;
                let server = origin(&settings.server).expect("validated Nextcloud origin");
                Ok(Request {
                    provider: Provider::Nextcloud,
                    url: format!("{server}/ocs/v2.php/apps/spreed/api/v4/room"),
                    payload: json!({
                        "roomType": 3,
                        "roomName": crate::draft_text::truncate(name, NEXTCLOUD_ROOM_LIMIT, "..."),
                    }),
                    authorization: format!(
                        "Basic {}",
                        STANDARD.encode(format!("{}:{}", settings.username, settings.password))
                    ),
                    nextcloud_origin: Some(server),
                    proxy,
                })
            }
            Input::ConstructorGroups => {
                let settings = self
                    .constructor_groups
                    .as_ref()
                    .ok_or(Failure::NotConfigured)?;
                let (full_name, creator_email) = profile.ok_or(Failure::Response)?;
                let name = locales
                    .gettext(language, "{full_name}'s Zulip room")
                    .replace("{full_name}", full_name);
                let key = &settings.access_key;
                let hash = Sha256::digest(format!("{key}|{}", settings.secret_key));
                let mut authorization = format!("Bearer {key}|");
                for octet in hash {
                    write!(authorization, "{octet:02x}").expect("writing to String succeeds");
                }
                Ok(Request {
                    provider: Provider::ConstructorGroups,
                    url: format!("{}/room/default", settings.server.trim_end_matches('/')),
                    payload: json!({"creator_email": creator_email, "name": name,
                        "fallback_name": format!("{name} ({realm}-{user})")}),
                    authorization,
                    nextcloud_origin: None,
                    proxy,
                })
            }
        }
    }
}

pub(super) fn origin(value: &str) -> Option<String> {
    if value.contains(['#', '\\', '?']) || value.chars().any(char::is_control) {
        return None;
    }
    let uri: Uri = value.parse().ok()?;
    let authority = uri.authority()?;
    let scheme = uri.scheme_str()?;
    if authority.as_str().contains('@') || !matches!(scheme, "http" | "https") {
        return None;
    }
    Some(format!("{scheme}://{authority}"))
}

pub(super) enum Failure {
    NotConfigured,
    Connection(String),
    Response,
}

impl Failure {
    pub(super) fn message(&self) -> &'static str {
        match self {
            Self::NotConfigured => "{provider_name} credentials have not been configured",
            Self::Connection(_) => "Error connecting to the {provider_name} server: {reason}",
            Self::Response => "Failed to create {provider_name} call",
        }
    }

    pub(super) fn render(&self, text: &str, provider: Provider) -> String {
        let message = text.replace("{provider_name}", provider.name());
        match self {
            Self::Connection(reason) => message.replace("{reason}", reason),
            _ => message,
        }
    }
}

pub(super) struct Request {
    provider: Provider,
    url: String,
    payload: Value,
    authorization: String,
    nextcloud_origin: Option<String>,
    proxy: Option<String>,
}

impl Request {
    pub(super) async fn run(self) -> Result<String, Failure> {
        tokio::task::spawn_blocking(move || self.send())
            .await
            .map_err(|_| Failure::Response)?
    }

    fn send(self) -> Result<String, Failure> {
        let (code, body) = self.post().map_err(|_| match self.provider {
            Provider::Nextcloud => Failure::Connection("Connection failed".to_owned()),
            Provider::ConstructorGroups => Failure::Response,
        })?;
        if !(200..300).contains(&code) {
            return Err(match self.provider {
                Provider::Nextcloud => Failure::Connection(format!(
                    "HTTP {code}: {}",
                    String::from_utf8_lossy(&body)
                        .chars()
                        .take(200)
                        .collect::<String>()
                )),
                Provider::ConstructorGroups => Failure::Response,
            });
        }
        let body: Value = serde_json::from_slice(&body).map_err(|_| Failure::Response)?;
        match self.nextcloud_origin {
            Some(origin) => {
                let token = body
                    .pointer("/ocs/data/token")
                    .and_then(Value::as_str)
                    .ok_or(Failure::Response)?;
                if token.is_empty()
                    || !token
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte))
                {
                    return Err(Failure::Response);
                }
                Ok(format!("{origin}/index.php/call/{token}"))
            }
            None => body
                .get("url")
                .and_then(Value::as_str)
                .filter(|url| !url.is_empty())
                .map(str::to_owned)
                .ok_or(Failure::Response),
        }
    }

    fn post(&self) -> Result<(u32, Vec<u8>), curl::Error> {
        let nextcloud = self.nextcloud_origin.is_some();
        post_json(
            &self.url,
            &self.payload,
            &self.authorization,
            PostOptions {
                proxy: self.proxy.as_deref().map(|proxy| (proxy, "video_calls")),
                user_agent: None,
                nextcloud_headers: nextcloud,
                timeout_secs: if nextcloud { 10 } else { 5 },
            },
        )
    }
}

pub(super) struct PostOptions<'a> {
    pub proxy: Option<(&'a str, &'a str)>,
    pub user_agent: Option<&'a str>,
    pub nextcloud_headers: bool,
    pub timeout_secs: u64,
}

pub(super) fn post_json(
    url: &str,
    payload: &Value,
    authorization: &str,
    options: PostOptions<'_>,
) -> Result<(u32, Vec<u8>), curl::Error> {
    let mut client = Easy::new();
    client.url(url)?;
    client.proxy(options.proxy.map_or("", |(proxy, _)| proxy))?;
    if let Some((_, role)) = options.proxy {
        client.noproxy("")?;
        let mut headers = List::new();
        headers.append(&format!("X-Smokescreen-Role: {role}"))?;
        client.proxy_headers(headers)?;
    }
    if let Some(agent) = options.user_agent {
        client.useragent(agent)?;
    }
    client.timeout(Duration::from_secs(options.timeout_secs))?;
    client.follow_location(false)?;
    client.max_filesize(MAX_RESPONSE_BYTES as u64)?;
    let mut headers = List::new();
    headers.append("Content-Type: application/json")?;
    headers.append(&format!("Authorization: {authorization}"))?;
    if options.nextcloud_headers {
        headers.append("OCS-APIRequest: true")?;
        headers.append("Accept: application/json")?;
    }
    client.http_headers(headers)?;
    client.post_fields_copy(payload.to_string().as_bytes())?;
    let mut body = Vec::new();
    {
        let mut transfer = client.transfer();
        transfer.write_function(|bytes| {
            if body.len() + bytes.len() > MAX_RESPONSE_BYTES {
                return Ok(0);
            }
            body.extend_from_slice(bytes);
            Ok(bytes.len())
        })?;
        transfer.perform()?;
    }
    Ok((client.response_code()?, body))
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let target = if browser {
        "@zulip_django_video_call_web"
    } else {
        "@zulip_django_video_call_api"
    };
    (StatusCode::NOT_IMPLEMENTED, [("x-accel-redirect", target)]).into_response()
}
