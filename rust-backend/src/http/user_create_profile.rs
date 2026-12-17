use argon2::{Algorithm, Argon2, Params, PasswordHasher, Version, password_hash::SaltString};
use rand::distr::{Alphanumeric, SampleString};
use tokio_postgres::{Row, Transaction};

use super::form::Form;

pub(super) struct Identity {
    pub email: String,
    pub full_name: String,
    pub password: String,
}

impl Identity {
    pub fn parse(form: &Form, minimum_length: usize, maximum_length: usize) -> Option<Self> {
        if form.value("method").is_some() {
            return None;
        }
        let email = form.value("email")?;
        let password = form.post_value("password")?;
        let full_name = form.value("full_name")?;
        if email.len() > 254
            || !super::password_api_key::standard_email(email)
            || password.is_empty()
            || !password.is_ascii()
            || !(minimum_length..=maximum_length).contains(&password.len())
            || password.as_bytes().iter().any(u8::is_ascii_control)
            || full_name.trim() != full_name
            || !(1..=100).contains(&full_name.len())
            || !full_name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b' ' | b'-' | b'\''))
        {
            return None;
        }
        let (local, domain) = email.split_once('@').expect("validated email");
        Some(Self {
            email: format!("{local}@{}", domain.to_ascii_lowercase()),
            full_name: full_name.to_owned(),
            password: password.to_owned(),
        })
    }
}

pub(super) fn hash_password(password: &str) -> Option<String> {
    let salt = Alphanumeric.sample_string(&mut rand::rng(), 22);
    let salt = SaltString::encode_b64(salt.as_bytes()).ok()?;
    let params = Params::new(102_400, 2, 8, Some(32)).ok()?;
    let argon = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    argon
        .hash_password(password.as_bytes(), &salt)
        .ok()
        .map(|hash| format!("argon2{hash}"))
}

pub(super) async fn insert(
    tx: &Transaction<'_>,
    realm: i32,
    email: &str,
    full_name: &str,
    password_hash: &str,
    api_key: &str,
) -> Result<Row, tokio_postgres::Error> {
    tx.query_one(
        "WITH pending AS (
            SELECT jsonb_populate_record(
                NULL::zulip.zerver_userprofile,
                (to_jsonb(d) - 'id') || jsonb_build_object(
                    'id', nextval(pg_get_serial_sequence('zulip.zerver_userprofile', 'id')),
                    'uuid', gen_random_uuid(),
                    'last_login', CURRENT_TIMESTAMP,
                    'date_joined', CURRENT_TIMESTAMP,
                    'password', $4::text,
                    'api_key', $5::text,
                    'email', $2::text,
                    'delivery_email', $2::text,
                    'full_name', $3::text,
                    'default_language', 'en',
                    'enable_login_emails', true,
                    'enable_marketing_emails', true,
                    'tos_version', '-1',
                    'is_superuser', false,
                    'is_staff', false,
                    'is_active', true,
                    'is_deleted', false,
                    'is_bot', false,
                    'role', 400,
                    'long_term_idle', false,
                    'is_mirror_dummy', false,
                    'is_imported_stub', false,
                    'can_forge_sender', false,
                    'can_create_users', false,
                    'can_change_user_emails', false,
                    'rate_limits', '',
                    'default_all_public_streams', false,
                    'timezone', '',
                    'avatar_source', 'G',
                    'avatar_version', 1,
                    'third_party_api_state', '{}'::jsonb,
                    'web_calendar', 'auto',
                    'web_font', 'auto',
                    'web_left_sidebar_show_avatars', true,
                    'web_ui_version', ''
                )
            ) AS profile
            FROM zulip.zerver_realmuserdefault d WHERE d.realm_id=$1
        )
        INSERT INTO zulip.zerver_userprofile
        SELECT (profile).* FROM pending
        RETURNING id, realm_id, full_name, delivery_email, api_key, date_joined,
            to_char(date_joined AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI') || '+00:00' AS date_joined_api",
        &[&realm, &email, &full_name, &password_hash, &api_key],
    ).await
}
