use std::fmt::Write;

use sha2::{Digest, Sha256};

/// The installation supplies the salt used to store its existing avatars.
pub fn base_path(user_id: i32, version: i16, realm_id: i32, salt: &str) -> String {
    let mut key = Sha256::new();
    key.update(format!("{user_id}:{version}:").as_bytes());
    key.update(salt.as_bytes());
    let hash = key.finalize();
    let mut path = format!("{realm_id}/");
    for byte in &hash[..20] {
        write!(&mut path, "{byte:02x}").expect("writing to a String succeeds");
    }
    path
}
