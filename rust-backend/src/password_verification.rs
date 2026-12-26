use argon2::{Algorithm, Argon2, Params, PasswordHasher, Version, password_hash::SaltString};
#[cfg(any(feature = "http", feature = "password-verification"))]
use argon2::{PasswordHash, PasswordVerifier};
#[cfg(any(feature = "http", feature = "password-verification"))]
use base64::{Engine as _, engine::general_purpose::STANDARD_NO_PAD};

#[cfg(any(feature = "http", feature = "password-verification"))]
const PARAMETERS: &str = "$argon2id$v=19$m=102400,t=2,p=8$";

#[cfg(any(feature = "http", feature = "password-verification"))]
pub(crate) fn current_hash(django_hash: &str) -> Option<&str> {
    let phc = django_hash.strip_prefix("argon2")?;
    let (salt, digest) = phc.strip_prefix(PARAMETERS)?.split_once('$')?;
    let salt = STANDARD_NO_PAD.decode(salt).ok()?;
    // Django's default salt generator produces 22 alphanumeric characters.
    // Older salts and rows that require rehashing use Django.
    if salt.len() < 22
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

pub fn encode_current(password: &str, salt: &[u8]) -> Option<String> {
    let salt = SaltString::encode_b64(salt).ok()?;
    let params = Params::new(102_400, 2, 8, Some(32)).ok()?;
    let argon = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    argon
        .hash_password(password.as_bytes(), &salt)
        .ok()
        .map(|hash| format!("argon2{hash}"))
}
