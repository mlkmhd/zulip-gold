use std::fmt::Write;

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::{Value, json};

use super::{form::Form, session::Sessions};

pub(super) const PATH: &str = "/api/v1/calls/bigbluebutton/create";
pub(super) const SESSION_PATH: &str = "/json/calls/bigbluebutton/create";
pub(super) const FIELDS: &[&str] = &["client", "meeting_name", "voice_only"];

pub(super) struct Meeting<'a> {
    name: &'a str,
    voice_only: bool,
}

impl<'a> Meeting<'a> {
    pub(super) fn from_form(form: &'a Form) -> Option<Self> {
        Some(Self {
            name: form.value("meeting_name")?,
            voice_only: form.json_bool("voice_only").ok()?.unwrap_or(false),
        })
    }

    pub(super) fn join_url(&self, user: i32, signer: &Sessions) -> String {
        let id = rand::random_range(100_000_000_000u64..=999_999_999_999);
        let object = json!({
            "meeting_id":format!("zulip-{id}"),
            "name":self.name,
            "lock_settings_disable_cam":self.voice_only,
            "moderator":user,
        });
        let payload = serialize_for_django(&object);
        let signature = signer.sign_bigbluebutton(&payload);
        format!("/calls/bigbluebutton/join?bigbluebutton={payload}:{signature}")
    }
}

fn serialize_for_django(object: &Value) -> String {
    // Django's signing JSONSerializer decodes bytes as Latin-1. Python's
    // JSON serializer escapes Unicode, including surrogate pairs.
    let utf8 = object.to_string();
    let mut ascii = String::with_capacity(utf8.len());
    for code in utf8.encode_utf16() {
        if code < 128 {
            ascii.push(char::from(code as u8));
        } else {
            write!(ascii, "\\u{code:04x}").expect("writing to a string");
        }
    }
    URL_SAFE_NO_PAD.encode(ascii)
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let upstream = if browser {
        "@zulip_django_bigbluebutton_web"
    } else {
        "@zulip_django_bigbluebutton_api"
    };
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", upstream)],
    )
        .into_response()
}
