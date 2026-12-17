use argon2::{Algorithm, Argon2, Params, PasswordHasher, Version, password_hash::SaltString};
use rand::distr::{Alphanumeric, SampleString};
use serde_json::{Value, json};
use std::time::SystemTime;
use tokio_postgres::{Error, Row, Transaction};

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
            || !standard_full_name(full_name)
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

pub(super) fn standard_full_name(full_name: &str) -> bool {
    full_name.trim() == full_name
        && (1..=100).contains(&full_name.len())
        && full_name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b' ' | b'-' | b'\''))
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

pub(super) struct BotProfile<'a> {
    pub model_defaults: &'a serde_json::Map<String, Value>,
    pub owner: i32,
    pub subscribe_to_all_public: bool,
}

pub(super) struct NewProfile<'a> {
    pub realm: i32,
    pub email: &'a str,
    pub full_name: &'a str,
    pub password_hash: &'a str,
    pub api_key: &'a str,
    pub bot: Option<BotProfile<'a>>,
}

pub(super) async fn insert(tx: &Transaction<'_>, input: NewProfile<'_>) -> Result<Row, Error> {
    let (defaults, bot_fields) = match input.bot {
        Some(bot) => (
            Some(serde_json::to_string(bot.model_defaults).expect("model defaults serialize")),
            json!({"bot_type":1,"bot_owner_id":bot.owner,"is_bot":true,"tos_version":null,
                "email_address_visibility":1,"default_all_public_streams":bot.subscribe_to_all_public}),
        ),
        None => (None, json!({})),
    };
    tx.query_one(
        "WITH pending AS (
            SELECT jsonb_populate_record(
                NULL::zulip.zerver_userprofile,
                COALESCE($6::text::jsonb, to_jsonb(d) - 'id') || jsonb_build_object(
                    'id', nextval(pg_get_serial_sequence('zulip.zerver_userprofile', 'id')),
                    'realm_id', $1::integer,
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
                ) || $7::text::jsonb
            ) AS profile
            FROM zulip.zerver_realmuserdefault d WHERE d.realm_id=$1
        )
        INSERT INTO zulip.zerver_userprofile
        SELECT (profile).* FROM pending
        RETURNING id, realm_id, full_name, delivery_email, api_key, date_joined,
            to_char(date_joined AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI') || '+00:00' AS date_joined_api",
        &[&input.realm, &input.email, &input.full_name, &input.password_hash, &input.api_key,
          &defaults, &bot_fields.to_string()],
    ).await
}

pub(super) async fn insert_memberships(
    tx: &Transaction<'_>,
    target: i32,
    groups: &[i64],
) -> Result<(), Error> {
    tx.execute(
        "INSERT INTO zulip.zerver_usergroupmembership (user_profile_id,user_group_id)
         SELECT $1,group_id FROM unnest($2::bigint[]) AS group_id",
        &[&target, &groups],
    )
    .await?;
    Ok(())
}

pub(super) async fn insert_audit(
    tx: &Transaction<'_>,
    (realm, actor, target): (i32, i32, i32),
    joined: SystemTime,
    counts: &Value,
    groups: &[i64],
) -> Result<(), Error> {
    let counts = json!({"10":counts}).to_string();
    tx.execute(
        "INSERT INTO zulip.zerver_realmauditlog
         (realm_id,acting_user_id,modified_user_id,event_type,event_time,extra_data,backfilled)
         VALUES ($1,$2,$3,101,$4,CAST($5 AS text)::jsonb,false)",
        &[&realm, &actor, &target, &joined, &counts],
    )
    .await?;
    tx.execute(
        "INSERT INTO zulip.zerver_realmauditlog
         (realm_id,acting_user_id,modified_user_id,modified_user_group_id,event_type,event_time,extra_data,backfilled)
         SELECT $1,$2,$3,group_id,703,$4,'{}'::jsonb,false
         FROM unnest($5::bigint[]) AS group_id",
        &[&realm, &actor, &target, &joined, &groups],
    ).await?;
    Ok(())
}

pub(super) fn person_add_event(
    target: i32,
    email: &str,
    name: &str,
    avatar: &str,
    joined: &str,
    bot_owner: Option<i32>,
) -> Value {
    let mut person = json!({
        "user_id":target, "email":email, "avatar_url":avatar, "avatar_source":"G",
        "avatar_version":1,"full_name":name,"is_admin":false,"is_owner":false,
        "is_guest":false,"role":400,"is_active":true,"is_imported_stub":false,
        "timezone":"","date_joined":joined,"delivery_email":email,"is_bot":bot_owner.is_some(),
    });
    if let Some(owner) = bot_owner {
        person["bot_type"] = json!(1);
        person["bot_owner_id"] = json!(owner);
    } else {
        person["profile_data"] = json!({});
    }
    json!({"person":person,"inaccessible_user":false,"type":"realm_user","op":"add"})
}
