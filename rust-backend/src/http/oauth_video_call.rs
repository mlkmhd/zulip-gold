use std::{
    io,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use axum::{
    http::{StatusCode, Uri},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio_postgres::{Client, Error, Transaction};

use super::{api_key_write::CacheManifest, form::Form, user_settings_write::UserCache};

#[derive(Clone, Copy)]
pub(super) enum Provider {
    GoogleMeet,
    Webex,
    Zoom,
}

impl Provider {
    pub(super) const ALL: [Self; 3] = [Self::GoogleMeet, Self::Webex, Self::Zoom];

    pub(super) fn cleared_event(self) -> Value {
        json!({"type":self.credential_event(),"value":false})
    }

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::GoogleMeet => "Google Meet",
            Self::Webex => "Webex",
            Self::Zoom => "Zoom",
        }
    }

    pub(super) fn slug(self) -> &'static str {
        match self {
            Self::GoogleMeet => "google_meet",
            Self::Webex => "webex",
            Self::Zoom => "zoom",
        }
    }

    pub(super) fn activity_name(self) -> &'static str {
        match self {
            Self::GoogleMeet => "make_google_meet_video_call",
            Self::Webex => "make_webex_video_call",
            Self::Zoom => "make_zoom_video_call",
        }
    }

    pub(super) fn credential_event(self) -> &'static str {
        match self {
            Self::GoogleMeet => "has_google_meet_token",
            Self::Webex => "has_webex_token",
            Self::Zoom => "has_zoom_token",
        }
    }
}

pub(super) struct Input {
    pub provider: Provider,
    video: bool,
}

impl Input {
    pub(super) fn from_form(provider: Provider, form: &Form) -> Option<Self> {
        if form.value("method").is_some() {
            return None;
        }
        let video = if matches!(provider, Provider::Zoom) {
            form.json_bool("is_video_call").ok()?.unwrap_or(true)
        } else {
            true
        };
        Some(Self { provider, video })
    }

    pub(super) fn fields(&self) -> &'static [&'static str] {
        if matches!(self.provider, Provider::Zoom) {
            &["client", "is_video_call"]
        } else {
            &["client"]
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FilePolicy {
    google_meet_endpoint: Option<String>,
    webex_meeting_endpoint: Option<String>,
    webex_room_endpoint: Option<String>,
    zoom_meeting_endpoint: Option<String>,
    zoom_server_account_configured: bool,
    profile_cache_manifest: PathBuf,
}

pub struct Policy {
    settings: FilePolicy,
    pub(super) manifest: CacheManifest,
}

impl Policy {
    pub fn from_file(path: &Path) -> io::Result<Self> {
        let settings: FilePolicy = serde_json::from_slice(&std::fs::read(path)?)?;
        if settings
            .webex_room_endpoint
            .as_deref()
            .and_then(provider_origin)
            != settings
                .webex_meeting_endpoint
                .as_deref()
                .and_then(provider_origin)
            || [
                &settings.google_meet_endpoint,
                &settings.webex_meeting_endpoint,
                &settings.webex_room_endpoint,
                &settings.zoom_meeting_endpoint,
            ]
            .into_iter()
            .flatten()
            .any(|url| provider_origin(url).is_none())
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid OAuth video API endpoint",
            ));
        }
        let manifest = CacheManifest::load(&settings.profile_cache_manifest)?;
        Ok(Self { settings, manifest })
    }

    pub(super) async fn prepare(
        &self,
        db: &Client,
        actor: i32,
        realm: i32,
        provider: Provider,
    ) -> Result<Option<Preparation>, Box<dyn std::error::Error + Send + Sync>> {
        if matches!(provider, Provider::Zoom) && self.settings.zoom_server_account_configured {
            return Ok(None);
        }
        let endpoint = match provider {
            Provider::GoogleMeet => &self.settings.google_meet_endpoint,
            Provider::Webex => &self.settings.webex_meeting_endpoint,
            Provider::Zoom => &self.settings.zoom_meeting_endpoint,
        };
        let Some(endpoint) = endpoint else {
            return Ok(Some(Preparation::Error(Failure::NotConfigured)));
        };
        let Some(row) = db
            .query_opt(
                "SELECT (third_party_api_state -> $3::text)::text FROM zulip.zerver_userprofile
             WHERE id=$1 AND realm_id=$2 AND is_active AND NOT is_bot",
                &[&actor, &realm, &provider.slug()],
            )
            .await?
        else {
            return Ok(None);
        };
        let token: Option<String> = row.try_get(0)?;
        let Some(token) = token else {
            return Ok(Some(Preparation::Error(Failure::InvalidToken)));
        };
        let parsed: Value = serde_json::from_str(&token)?;
        if parsed.is_null() || parsed.as_object().is_some_and(|token| token.is_empty()) {
            return Ok(Some(Preparation::Error(Failure::InvalidToken)));
        }
        let Some(access) = parsed.get("access_token").and_then(Value::as_str) else {
            return Ok(None);
        };
        if access.is_empty() {
            return Ok(Some(Preparation::Error(Failure::InvalidToken)));
        }
        if !access.bytes().all(|byte| byte.is_ascii_graphic())
            || parsed.get("token_type").is_some_and(|kind| {
                !kind
                    .as_str()
                    .is_some_and(|value| value.eq_ignore_ascii_case("Bearer"))
            })
        {
            return Ok(None);
        }
        if let Some(expiry) = parsed.get("expires_at") {
            let seconds = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs_f64();
            // An OAuth refresh has its own requests and writes. Delegate
            // before contacting the provider if this token needs refresh.
            if expiry
                .as_f64()
                .is_none_or(|expiry| expiry <= seconds + 10.0)
            {
                return Ok(None);
            }
        }
        Ok(Some(Preparation::Call(Authorized {
            endpoint: endpoint.clone(),
            room: self.settings.webex_room_endpoint.clone(),
            header: format!("Bearer {access}"),
            token,
        })))
    }
}

fn provider_origin(url: &str) -> Option<String> {
    let uri: Uri = url.parse().ok()?;
    if uri.scheme_str() != Some("https") && uri.host() != Some("127.0.0.1") {
        return None;
    }
    super::video_call_create::origin(url)
}

pub(super) enum Preparation {
    Error(Failure),
    Call(Authorized),
}

pub(super) enum Failure {
    NotConfigured,
    InvalidToken,
    PublicRoom,
    Create,
}

impl Failure {
    pub(super) fn message(&self) -> &'static str {
        match self {
            Self::NotConfigured => "{provider_name} credentials have not been configured",
            Self::InvalidToken => "Invalid {provider_name} access token",
            Self::PublicRoom => "Failed to create {provider_name} public room.",
            Self::Create => "Failed to create {provider_name} call",
        }
    }

    pub(super) fn code(&self) -> &'static str {
        if matches!(self, Self::InvalidToken) {
            "INVALID_VIDEO_CALL_PROVIDER_TOKEN"
        } else {
            "BAD_REQUEST"
        }
    }
}

pub(super) struct Authorized {
    endpoint: String,
    room: Option<String>,
    header: String,
    token: String,
}

impl Authorized {
    pub(super) async fn call(&self, input: &Input, db: &Client) -> Result<String, Failure> {
        let payload = match input.provider {
            Provider::GoogleMeet => json!({}),
            Provider::Zoom => {
                json!({"settings":{"host_video":input.video,"participant_video":input.video},"default_password":true})
            }
            Provider::Webex => {
                let endpoint = self.room.as_ref().expect("validated Webex room URL");
                let payload = json!({"title":"Webex Zulip Meeting","isPublic":true,
                    "description":"A Webex meeting created via the Zulip client."});
                let (status, body) = post(endpoint.clone(), payload, self.header.clone()).await?;
                match status {
                    401 => return Err(Failure::InvalidToken),
                    403 => {
                        let times = db.query_one(
                            "WITH t AS (SELECT clock_timestamp() AT TIME ZONE 'UTC' AS now)
                             SELECT to_char(now,'YYYY-MM-DD\"T\"HH24:MI:SS\"+00:00\"'),
                                    to_char(now + interval '40 minutes','YYYY-MM-DD\"T\"HH24:MI:SS\"+00:00\"') FROM t", &[],
                        ).await.map_err(|_| Failure::Create)?;
                        json!({"scheduledType":"personalRoomMeeting","start":times.get::<_,String>(0),
                            "end":times.get::<_,String>(1),"title":"Webex Personal Room Meeting"})
                    }
                    200..=299 => {
                        let room: Value =
                            serde_json::from_slice(&body).map_err(|_| Failure::PublicRoom)?;
                        let id = room
                            .get("id")
                            .and_then(Value::as_str)
                            .ok_or(Failure::PublicRoom)?;
                        json!({"adhoc":true,"roomId":id,"title":"Webex Ad-hoc meeting"})
                    }
                    _ => return Err(Failure::PublicRoom),
                }
            }
        };
        let (status, bytes) = post(self.endpoint.clone(), payload, self.header.clone()).await?;
        if status == 401 {
            return Err(Failure::InvalidToken);
        }
        if !(200..300).contains(&status) {
            return Err(Failure::Create);
        }
        let body: Value = serde_json::from_slice(&bytes).map_err(|_| Failure::Create)?;
        let field = match input.provider {
            Provider::GoogleMeet => "meetingUri",
            Provider::Webex => "webLink",
            Provider::Zoom => "join_url",
        };
        body.get(field)
            .and_then(Value::as_str)
            .filter(|url| !url.is_empty())
            .map(str::to_owned)
            .ok_or(Failure::Create)
    }

    pub(super) async fn invalidate(
        &self,
        tx: &Transaction<'_>,
        (user, realm): (i32, i32),
        provider: Provider,
    ) -> Result<Option<(UserCache, Value)>, Error> {
        let Some(cache) = UserCache::prepare(tx, user, realm, false).await? else {
            return Ok(None);
        };
        let changed = tx.execute(
            "UPDATE zulip.zerver_userprofile
             SET third_party_api_state=jsonb_set(third_party_api_state, ARRAY[$3::text], 'null', true)
             WHERE id=$1 AND realm_id=$2 AND third_party_api_state -> $3::text=$4::text::jsonb",
            &[&user,&realm,&provider.slug(),&self.token],
        ).await?;
        Ok((changed == 1).then_some((cache, provider.cleared_event())))
    }
}

async fn post(url: String, payload: Value, header: String) -> Result<(u32, Vec<u8>), Failure> {
    tokio::task::spawn_blocking(move || {
        super::video_call_create::post_json(
            &url,
            &payload,
            &header,
            super::video_call_create::PostOptions {
                proxy: None,
                user_agent: None,
                nextcloud_headers: false,
                timeout_secs: 10,
            },
        )
    })
    .await
    .map_err(|_| Failure::Create)?
    .map_err(|_| Failure::Create)
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let target = if browser {
        "@zulip_django_oauth_video_web"
    } else {
        "@zulip_django_oauth_video_api"
    };
    (StatusCode::NOT_IMPLEMENTED, [("x-accel-redirect", target)]).into_response()
}
