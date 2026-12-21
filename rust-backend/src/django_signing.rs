use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};

pub(crate) const SESSION_SALT: &[u8] = b"django.contrib.sessions.SessionStoresigner";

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

pub(crate) fn sign_session_payload(key: &[u8; 32], value: &[u8], timestamp: u64) -> String {
    let text = format!("{}:{}", URL_SAFE_NO_PAD.encode(value), base62(timestamp));
    let signature = URL_SAFE_NO_PAD.encode(mac(key, text.as_bytes()).finalize().into_bytes());
    format!("{text}:{signature}")
}
