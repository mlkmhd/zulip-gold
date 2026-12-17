use std::{collections::HashMap, io, path::Path};

use axum::{
    http::{StatusCode, Uri},
    response::{IntoResponse, Response},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio_postgres::{Client, Error};

use super::form::Form;

pub(super) const PATH: &str = "/api/v1/mobile_push/test_notification";
pub(super) const SESSION_PATH: &str = "/json/mobile_push/test_notification";
pub(super) const FIELDS: &[&str] = &["client", "token"];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    services_url: String,
    organization_id: String,
    organization_key: String,
    server_version: String,
    external_host: String,
    realm_urls: HashMap<i32, String>,
    proxy: Option<String>,
}

impl Policy {
    pub fn from_file(path: &Path) -> io::Result<Self> {
        let policy: Self = serde_json::from_slice(&std::fs::read(path)?)?;
        if bouncer_origin(&policy.services_url).is_none()
            || policy.organization_id.contains(':')
            || [
                &policy.organization_id,
                &policy.organization_key,
                &policy.server_version,
                &policy.external_host,
            ]
            .iter()
            .any(|value| value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_graphic()))
            || policy
                .realm_urls
                .values()
                .any(|url| super::video_call_create::origin(url).is_none())
            || policy
                .proxy
                .as_deref()
                .is_some_and(|proxy| super::video_call_create::origin(proxy).is_none())
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid push bouncer settings",
            ));
        }
        Ok(policy)
    }

    pub(super) async fn prepare(
        &self,
        database: &Client,
        (actor, realm): (i32, i32),
        input: &Input,
    ) -> Result<Option<Prepared>, Error> {
        let Some(realm_url) = self.realm_urls.get(&realm) else {
            return Ok(None);
        };
        let Some(params) = database
            .query_opt(
                "SELECT r.uuid::text, r.name, u.uuid::text FROM zulip.zerver_realm r
             JOIN zulip.zerver_userprofile u ON u.realm_id=r.id
             WHERE r.id=$1 AND u.id=$2 AND u.is_active AND NOT u.is_bot",
                &[&realm, &actor],
            )
            .await?
        else {
            return Ok(None);
        };
        let rows = database
            .query(
                "SELECT token, kind FROM zulip.zerver_pushdevicetoken
             WHERE user_id=$1 AND ($2::text IS NULL OR token=$2::text) ORDER BY id LIMIT 1001",
                &[&actor, &input.token],
            )
            .await?;
        if rows.len() > 1000 || (input.token.is_some() && rows.len() > 1) {
            return Ok(None);
        }
        if input.token.is_some() && rows.is_empty() {
            return Ok(Some(Prepared::Unrecognized));
        }
        let realm_uuid: &str = params.try_get(0)?;
        let realm_name: &str = params.try_get(1)?;
        let user_uuid: &str = params.try_get(2)?;
        let base = json!({"server":self.external_host,"realm_id":realm,"realm_uri":realm_url,
            "realm_url":realm_url,"realm_name":realm_name,"user_id":actor});
        let mut requests = Vec::with_capacity(rows.len());
        for row in rows {
            let token: &str = row.try_get(0)?;
            let kind: i16 = row.try_get(1)?;
            requests.push(
                json!({"realm_uuid":realm_uuid,"user_uuid":user_uuid,"user_id":actor,
                "token":token,"token_kind":kind,"base_payload":base}),
            );
        }
        Ok(Some(Prepared::Send(requests)))
    }

    pub(super) async fn send(&self, prepared: Prepared) -> Result<(), Failure> {
        let Prepared::Send(requests) = prepared else {
            return Err(Failure::Unrecognized);
        };
        if requests.is_empty() {
            return Ok(());
        }
        let transport = self.transport("push/test_notification");
        tokio::task::spawn_blocking(move || {
            for request in requests {
                let (status, bytes) = transport.post(&request)?;
                if status >= 500 {
                    return Err(Failure::Server(status));
                }
                let data: Value = serde_json::from_slice(&bytes).map_err(|_| Failure::Remote)?;
                if status >= 400 {
                    let message = data
                        .get("msg")
                        .and_then(Value::as_str)
                        .ok_or(Failure::Remote)?;
                    return Err(match data.get("code").and_then(Value::as_str) {
                        Some("INVALID_REMOTE_PUSH_DEVICE_TOKEN") => Failure::UnrecognizedRemote,
                        Some("INVALID_ZULIP_SERVER" | "PUSH_NOTIFICATIONS_DISALLOWED") => {
                            Failure::Remote
                        }
                        _ => Failure::Client(message.to_owned()),
                    });
                }
                if status != 200 {
                    return Err(Failure::Remote);
                }
            }
            Ok(())
        })
        .await
        .map_err(|_| Failure::Remote)?
    }

    pub(super) fn realm_url(&self, realm: i32) -> Option<&str> {
        self.realm_urls.get(&realm).map(String::as_str)
    }

    pub(super) async fn post(
        &self,
        endpoint: &str,
        payload: Value,
    ) -> Result<(u32, Vec<u8>), Failure> {
        let transport = self.transport(endpoint);
        tokio::task::spawn_blocking(move || transport.post(&payload))
            .await
            .map_err(|_| Failure::Remote)?
    }

    fn transport(&self, endpoint: &str) -> Transport {
        let origin = bouncer_origin(&self.services_url).expect("validated bouncer URL");
        Transport {
            url: format!("{origin}/api/v1/remotes/{endpoint}"),
            authorization: format!(
                "Basic {}",
                STANDARD.encode(format!(
                    "{}:{}",
                    self.organization_id, self.organization_key
                ))
            ),
            user_agent: format!("ZulipServer/{}", self.server_version),
            proxy: self.proxy.clone(),
        }
    }
}

struct Transport {
    url: String,
    authorization: String,
    user_agent: String,
    proxy: Option<String>,
}

impl Transport {
    fn post(&self, data: &Value) -> Result<(u32, Vec<u8>), Failure> {
        super::video_call_create::post_json(
            &self.url,
            data,
            &self.authorization,
            super::video_call_create::PostOptions {
                proxy: self
                    .proxy
                    .as_deref()
                    .map(|address| (address, "push_bouncer")),
                user_agent: Some(&self.user_agent),
                nextcloud_headers: false,
                timeout_secs: 15,
            },
        )
        .map_err(Failure::Transport)
    }
}

fn bouncer_origin(value: &str) -> Option<String> {
    let uri: Uri = value.parse().ok()?;
    if uri.scheme_str() != Some("https") && uri.host() != Some("127.0.0.1") {
        return None;
    }
    super::video_call_create::origin(value)
}

pub(super) struct Input {
    token: Option<String>,
}

impl Input {
    pub(super) fn from_form(form: &Form) -> Option<Self> {
        if form.value("method").is_some() {
            return None;
        }
        let token = form.value("token").map(str::to_owned);
        if token.as_deref().is_some_and(|token| token.contains('\0')) {
            return None;
        }
        Some(Self { token })
    }
}

pub(super) enum Prepared {
    Unrecognized,
    Send(Vec<Value>),
}

pub(super) enum Failure {
    Unrecognized,
    UnrecognizedRemote,
    Client(String),
    Transport(curl::Error),
    Server(u32),
    Remote,
}

impl Failure {
    pub(super) fn status(&self) -> StatusCode {
        match self {
            Self::Unrecognized | Self::UnrecognizedRemote | Self::Client(_) => {
                StatusCode::BAD_REQUEST
            }
            Self::Transport(_) | Self::Server(_) => StatusCode::BAD_GATEWAY,
            Self::Remote => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    pub(super) fn code(&self) -> &'static str {
        match self {
            Self::Unrecognized => "INVALID_PUSH_DEVICE_TOKEN",
            Self::UnrecognizedRemote => "INVALID_REMOTE_PUSH_DEVICE_TOKEN",
            _ => "BAD_REQUEST",
        }
    }

    pub(super) fn message(&self) -> &'static str {
        match self {
            Self::Unrecognized => "Device not recognized",
            Self::UnrecognizedRemote => "Device not recognized by the push bouncer",
            Self::Client(_) => "",
            Self::Transport(_) => "{error} while trying to connect to push notification bouncer",
            Self::Server(_) => "Received {status} from push notification bouncer",
            Self::Remote => "Internal server error",
        }
    }

    pub(super) fn render(&self, translated: &str) -> String {
        match self {
            Self::Client(message) => message.clone(),
            Self::Server(status) => translated.replace("{status}", &status.to_string()),
            Self::Transport(error) => {
                let kind = if error.is_operation_timedout() {
                    "ReadTimeout"
                } else if error.is_ssl_connect_error() || error.is_peer_failed_verification() {
                    "SSLError"
                } else {
                    "ConnectionError"
                };
                translated.replace("{error}", kind)
            }
            _ => translated.to_owned(),
        }
    }
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let destination = if browser {
        "@zulip_django_push_test_web"
    } else {
        "@zulip_django_push_test_api"
    };
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", destination)],
    )
        .into_response()
}
