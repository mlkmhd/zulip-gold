//! Construct password reset links accepted by the Django-compatible account routes.

use std::time::{SystemTime, UNIX_EPOCH};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use tokio_postgres::Row;

use crate::django_signing::{derive_key, password_reset_token};

const EPOCH: u64 = 978_307_200;
const SALT: &[u8] = b"django.contrib.auth.tokens.PasswordResetTokenGenerator";

pub(super) fn key(secret: &str) -> [u8; 32] {
    derive_key(SALT, secret)
}

pub(super) fn url(key: &[u8; 32], origin: &str, account: &Row) -> Option<String> {
    let id = URL_SAFE_NO_PAD.encode(account.get::<_, i32>("id").to_string());
    let now = timestamp()?;
    let token = token_for(key, account, now, &base36(now));
    Some(format!("{origin}/accounts/password/reset/{id}/{token}/"))
}

pub(super) fn timestamp() -> Option<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_secs()
        .checked_sub(EPOCH)
}

fn base36(mut value: u64) -> String {
    const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut digits = Vec::new();
    loop {
        digits.push(char::from(DIGITS[(value % 36) as usize]));
        value /= 36;
        if value == 0 {
            return digits.into_iter().rev().collect();
        }
    }
}

pub(super) fn token_for(key: &[u8; 32], account: &Row, seconds: u64, stamp: &str) -> String {
    let payload = format!(
        "{}{}{}{seconds}{}",
        account.get::<_, i32>("id"),
        account.get::<_, &str>("password"),
        account.get::<_, &str>("last_login"),
        account.get::<_, &str>("email"),
    );
    password_reset_token(key, stamp, payload.as_bytes())
}
