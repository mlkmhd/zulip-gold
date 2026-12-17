//! Write the version-1 NaCl SecretBox format consumed by Zulip mobile clients.

use base64::{Engine as _, engine::general_purpose::STANDARD};
use crypto_secretbox::{KeyInit, Nonce, XSalsa20Poly1305, aead::Aead};

pub(super) fn encrypt(payload: &[u8], versioned_key: &[u8]) -> Option<String> {
    let key = versioned_key.strip_prefix(b"1")?;
    let cipher = XSalsa20Poly1305::new_from_slice(key).ok()?;
    let nonce = Nonce::from(rand::random::<[u8; 24]>());
    let ciphertext = cipher.encrypt(&nonce, payload).ok()?;
    let mut encoded = Vec::with_capacity(nonce.len() + ciphertext.len());
    encoded.extend_from_slice(&nonce);
    encoded.extend(ciphertext);
    Some(STANDARD.encode(encoded))
}
