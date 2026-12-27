use argon2::{Algorithm, Argon2, Params, PasswordHasher, Version, password_hash::SaltString};
#[cfg(any(feature = "http", feature = "password-verification"))]
use argon2::{PasswordHash, PasswordVerifier};
#[cfg(any(feature = "http", feature = "password-verification"))]
use base64::{Engine as _, engine::general_purpose::STANDARD_NO_PAD};

#[cfg(any(feature = "http", feature = "password-verification"))]
const PARAMETERS: &str = "$argon2id$v=19$m=102400,t=2,p=8$";

#[cfg(any(feature = "http", feature = "password-verification"))]
pub(crate) fn current_hash(django_hash: &str) -> Option<&str> {
    // Django's default salt generator produces 22 alphanumeric characters.
    argon2id_hash(django_hash, 22)
}

#[cfg(any(feature = "http", feature = "password-verification"))]
fn argon2id_hash(django_hash: &str, minimum_salt_length: usize) -> Option<&str> {
    let phc = django_hash.strip_prefix("argon2")?;
    let (salt, digest) = phc.strip_prefix(PARAMETERS)?.split_once('$')?;
    let salt = STANDARD_NO_PAD.decode(salt).ok()?;
    if salt.len() < minimum_salt_length
        || !salt.iter().all(u8::is_ascii_alphanumeric)
        || STANDARD_NO_PAD.decode(digest).ok()?.len() != 32
    {
        return None;
    }
    PasswordHash::new(phc).ok()?;
    Some(phc)
}

#[cfg(any(feature = "http", feature = "password-verification"))]
pub(crate) fn verify(password: &str, hash: &str) -> bool {
    PasswordHash::new(hash).is_ok_and(|hash| {
        Argon2::default()
            .verify_password(password.as_bytes(), &hash)
            .is_ok()
    })
}

#[cfg(feature = "http")]
fn legacy_hash(encoded: &str) -> Option<(std::num::NonZeroU32, &[u8], [u8; 32])> {
    use base64::engine::general_purpose::STANDARD;

    let (iterations, encoded) = encoded.strip_prefix("pbkdf2_sha256$")?.split_once('$')?;
    let (salt, digest) = encoded.split_once('$')?;
    let iterations: std::num::NonZeroU32 = iterations.parse().ok()?;
    // Bound the cost of processing records from older databases or custom hashers.
    if iterations.get() > 4_000_000 || salt.is_empty() || salt.len() > 64 || digest.len() != 44 {
        return None;
    }
    let digest = STANDARD.decode(digest).ok()?.try_into().ok()?;
    Some((iterations, salt.as_bytes(), digest))
}

#[cfg(feature = "http")]
pub(crate) fn supported_for_http(django_hash: &str, standalone: bool) -> bool {
    if standalone {
        argon2id_hash(django_hash, 12).is_some() || legacy_hash(django_hash).is_some()
    } else {
        current_hash(django_hash).is_some()
    }
}

#[cfg(feature = "http")]
pub(crate) fn verify_django_encoded(password: &str, django_hash: &str) -> bool {
    if let Some(hash) = argon2id_hash(django_hash, 12) {
        return verify(password, hash);
    }
    let Some((iterations, salt, digest)) = legacy_hash(django_hash) else {
        return false;
    };
    ring::pbkdf2::verify(
        ring::pbkdf2::PBKDF2_HMAC_SHA256,
        iterations,
        salt,
        password.as_bytes(),
        &digest,
    )
    .is_ok()
}

pub fn encode_current(password: &str, salt: &[u8]) -> Option<String> {
    let salt = SaltString::encode_b64(salt).ok()?;
    let params = Params::new(102_400, 2, 8, Some(32)).ok()?;
    let argon = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    argon
        .hash_password(password.as_bytes(), &salt)
        .ok()
        .map(|hash| format!("argon2{hash}"))
}

#[cfg(all(test, feature = "http"))]
mod tests {
    use super::*;

    #[test]
    fn checks_an_older_django_argon2id_salt_in_standalone_mode() {
        let password = "Zulip fixture only";
        let older = encode_current(password, b"LegacySalt12").unwrap();
        let current = encode_current(password, b"CurrentFixtureSalt1234").unwrap();
        assert!(!supported_for_http(&older, false));
        assert!(supported_for_http(&older, true));
        assert!(supported_for_http(&current, false));
        assert!(supported_for_http(&current, true));
        assert!(verify_django_encoded(password, &older));
        assert!(verify_django_encoded(password, &current));
    }

    #[test]
    fn checks_a_django_pbkdf2_record_in_standalone_mode() {
        let encoded = "pbkdf2_sha256$1000000$legacySaltFromDjango$FatkmRWo2vhaQZIgQfabVwvOp+uvi5TDeL1LCj59Vns=";
        assert!(supported_for_http(encoded, true));
        assert!(!supported_for_http(encoded, false));
        assert!(verify_django_encoded("گذرواژهٔ آزمایشی", encoded));
        assert!(!verify_django_encoded("wrong password", encoded));
        let unsupported = encoded.replacen("1000000", "4000001", 1);
        assert!(!supported_for_http(&unsupported, true));
        assert!(!verify_django_encoded("گذرواژهٔ آزمایشی", &unsupported));
        assert!(!supported_for_http("pbkdf2_sha256$0$salt$invalid", true));
    }
}
