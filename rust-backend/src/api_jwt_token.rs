//! Verification of HS256 tokens used by Zulip authentication.

use std::time::{SystemTime, UNIX_EPOCH};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use hmac::{Hmac, KeyInit, Mac};
use serde_json::Value;
use sha2::Sha256;

pub(super) enum Claims {
    Authenticated(String),
    Invalid,
    MissingEmail,
    Delegate,
}

#[cfg(feature = "http")]
pub(super) fn authenticate(encoded: &str, expected_key: &[u8], now: SystemTime) -> Claims {
    verify(encoded, expected_key, now, false)
}

#[cfg(feature = "python")]
pub(super) fn authenticate_standard(encoded: &str, expected_key: &[u8], now: SystemTime) -> Claims {
    verify(encoded, expected_key, now, true)
}

fn verify(encoded: &str, expected_key: &[u8], now: SystemTime, standard_header: bool) -> Claims {
    if encoded.len() > 16_384 || encoded.contains('=') {
        return Claims::Delegate;
    }
    let Some((signed, signature)) = encoded.rsplit_once('.') else {
        return Claims::Invalid;
    };
    let Some((head, payload)) = signed.split_once('.') else {
        return Claims::Invalid;
    };
    let (Some(header), Ok(signature)) =
        (decode_json_object(head), URL_SAFE_NO_PAD.decode(signature))
    else {
        return Claims::Invalid;
    };
    if header.get("alg").and_then(Value::as_str) != Some("HS256") {
        return Claims::Invalid;
    }
    if standard_header
        && header.iter().any(|(name, value)| {
            !matches!(name.as_str(), "alg" | "typ" | "kid") || !value.is_string()
        })
    {
        return Claims::Delegate;
    }
    let mut mac =
        Hmac::<Sha256>::new_from_slice(expected_key).expect("HMAC accepts variable-length keys");
    mac.update(signed.as_bytes());
    if mac.verify_slice(&signature).is_err() {
        return Claims::Invalid;
    }
    let Some(payload) = decode_json_object(payload) else {
        return Claims::Invalid;
    };
    // No audience or issuer is passed to PyJWT by the API handler. A
    // present, nonempty audience fails default validation.
    if payload.get("aud").is_some_and(|audience| {
        !audience.is_null()
            && audience.as_str().is_none_or(|text| !text.is_empty())
            && audience.as_array().is_none_or(|values| !values.is_empty())
    }) || ["sub", "jti"]
        .into_iter()
        .any(|key| payload.get(key).is_some_and(|value| !value.is_string()))
    {
        return Claims::Invalid;
    }
    let Ok(since_epoch) = now.duration_since(UNIX_EPOCH) else {
        return Claims::Delegate;
    };
    for field in ["iat", "nbf", "exp"] {
        if let Some(value) = payload.get(field) {
            // PyJWT also accepts selected numeric strings and floats.
            let Some(timestamp) = value.as_i64() else {
                return Claims::Delegate;
            };
            let seconds = since_epoch.as_secs_f64();
            if (field == "exp" && timestamp as f64 <= seconds)
                || (field != "exp" && timestamp as f64 > seconds)
            {
                return Claims::Invalid;
            }
        }
    }
    match payload.get("email") {
        None | Some(Value::Null) => Claims::MissingEmail,
        Some(Value::String(email)) if !email.contains('\0') => Claims::Authenticated(email.clone()),
        _ => Claims::Delegate,
    }
}

fn decode_json_object(encoded: &str) -> Option<serde_json::Map<String, Value>> {
    let bytes = URL_SAFE_NO_PAD.decode(encoded).ok()?;
    serde_json::from_slice(&bytes).ok()
}
