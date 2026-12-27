use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};

pub(crate) const SESSION_SALT: &[u8] = b"django.contrib.sessions.SessionStoresigner";

const MAX_SESSION_BYTES: usize = 1024 * 1024;

pub(crate) fn derive_key(salt: &[u8], secret: &str) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(salt);
    hash.update(secret.as_bytes());
    hash.finalize().into()
}

pub(crate) fn mac(key: &[u8; 32], value: &[u8]) -> Hmac<Sha256> {
    let mut mac = Hmac::new_from_slice(key).expect("SHA-256 key");
    mac.update(value);
    mac
}

pub(crate) fn base62(mut timestamp: u64) -> String {
    const ALPHABET: &[u8; 62] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
    let mut reversed = Vec::new();
    loop {
        reversed.push(char::from(ALPHABET[(timestamp % 62) as usize]));
        timestamp /= 62;
        if timestamp == 0 {
            return reversed.into_iter().rev().collect();
        }
    }
}

pub(crate) fn sign_session_payload(
    key: &[u8; 32],
    value: &[u8],
    timestamp: u64,
    compressed: bool,
) -> String {
    let prefix = if compressed { "." } else { "" };
    let text = format!(
        "{prefix}{}:{}",
        URL_SAFE_NO_PAD.encode(value),
        base62(timestamp)
    );
    let signature = URL_SAFE_NO_PAD.encode(mac(key, text.as_bytes()).finalize().into_bytes());
    format!("{text}:{signature}")
}

pub(crate) fn decode_session_payload(key: &[u8; 32], signed: &str) -> Option<Vec<u8>> {
    use std::io::Read as _;

    use flate2::read::ZlibDecoder;

    if signed.len() > MAX_SESSION_BYTES {
        return None;
    }
    let (value, signature) = signed.rsplit_once(':')?;
    let signature = URL_SAFE_NO_PAD.decode(signature).ok()?;
    mac(key, value.as_bytes()).verify_slice(&signature).ok()?;
    let (payload, timestamp) = value.rsplit_once(':')?;
    if timestamp.is_empty() || !timestamp.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
        return None;
    }
    let Some(payload) = payload.strip_prefix('.') else {
        return URL_SAFE_NO_PAD.decode(payload).ok();
    };
    let compressed = URL_SAFE_NO_PAD.decode(payload).ok()?;
    let mut json = Vec::new();
    ZlibDecoder::new(&compressed[..])
        .take(MAX_SESSION_BYTES as u64 + 1)
        .read_to_end(&mut json)
        .ok()?;
    (json.len() <= MAX_SESSION_BYTES).then_some(json)
}

#[cfg(feature = "python")]
pub(crate) fn sign_password_reset_payload(
    salt: &[u8],
    secret: &str,
    timestamp: &str,
    payload: &[u8],
) -> String {
    password_reset_token(&derive_key(salt, secret), timestamp, payload)
}

pub(crate) fn password_reset_token(key: &[u8; 32], timestamp: &str, payload: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let digest = mac(key, payload).finalize().into_bytes();
    let mut token = String::with_capacity(timestamp.len() + 1 + digest.len());
    token.push_str(timestamp);
    token.push('-');
    // Django retains one hex digit per digest byte for password reset links.
    token.extend(
        digest
            .iter()
            .map(|byte| char::from(HEX[usize::from(byte >> 4)])),
    );
    token
}

#[cfg(feature = "python")]
pub(crate) fn encode_session(
    value: &[u8],
    secret: &str,
    timestamp: u64,
) -> std::io::Result<String> {
    use std::io::Write as _;

    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(value)?;
    let compressed = encoder.finish()?;
    let key = derive_key(SESSION_SALT, secret);
    if compressed.len() + 1 < value.len() {
        Ok(sign_session_payload(&key, &compressed, timestamp, true))
    } else {
        Ok(sign_session_payload(&key, value, timestamp, false))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn django_serialized_session_matches_reference_signature() {
        let json = br#"{"a":"\u0641\u0627\u0631\u0633\u06cc"}"#;
        let key = derive_key(SESSION_SALT, "session-test-é");
        assert_eq!(
            sign_session_payload(&key, json, 1_700_000_000, false),
            "eyJhIjoiXHUwNjQxXHUwNjI3XHUwNjMxXHUwNjMzXHUwNmNjIn0:1r31eq:VfYZyoJ6fnOHrs4wfWLJhSqdQdzbIE94glrbY0y8VGo"
        );
    }
}
