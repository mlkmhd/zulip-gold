use rand::distr::{Alphanumeric, SampleString};
use serde_json::{Value, json};
use std::time::SystemTime;
use tokio_postgres::{Error, Row, Transaction};

use super::{database::postgres_sql, form::Form};
use crate::account_creation_writes::{INSERT_AUDIT, INSERT_MEMBERSHIPS};

pub(super) struct Identity {
    pub email: String,
    pub full_name: String,
    pub password: Option<String>,
}

impl Identity {
    pub fn parse(form: &Form, minimum_length: usize, maximum_length: usize) -> Option<Self> {
        if form.value("method").is_some() {
            return None;
        }
        let name = form.value("full_name")?;
        let password = form.post_value("password")?;
        if !standard_full_name(name) || !password.is_ascii() {
            return None;
        }
        Self::validated(
            form.value("email")?,
            name,
            password,
            minimum_length,
            maximum_length,
        )
    }

    pub(super) fn from_email(
        form: &Form,
        email: &str,
        minimum_length: usize,
        maximum_length: usize,
    ) -> Option<Self> {
        let name = super::user_name_write::supported_name(form.post_value("full_name")?)?;
        if name.is_empty() {
            return None;
        }
        Self::validated(
            email,
            name,
            form.post_value("password")?,
            minimum_length,
            maximum_length,
        )
    }

    fn validated(
        email: &str,
        full_name: &str,
        password: &str,
        minimum_length: usize,
        maximum_length: usize,
    ) -> Option<Self> {
        if password.is_empty()
            || !(minimum_length..=maximum_length).contains(&password.chars().count())
            || password.chars().any(char::is_control)
        {
            return None;
        }
        Self::with_credential(email, full_name, Some(password.to_owned()))
    }

    pub(super) fn from_directory(email: &str, name: &str) -> Option<Self> {
        let name = super::user_name_write::supported_name(name)?;
        Self::with_credential(email, name, None)
    }

    fn with_credential(email: &str, full_name: &str, password: Option<String>) -> Option<Self> {
        if email.len() > 254
            || !super::password_api_key::standard_email(email)
            || full_name.is_empty()
        {
            return None;
        }
        let (local, domain) = email.split_once('@').expect("validated email");
        Some(Self {
            email: format!("{local}@{}", domain.to_ascii_lowercase()),
            full_name: full_name.to_owned(),
            password,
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
    crate::password_verification::encode_current(password, salt.as_bytes())
}

pub(super) fn unusable_password() -> String {
    format!("!{}", Alphanumeric.sample_string(&mut rand::rng(), 40))
}

pub(super) struct BotProfile<'a> {
    pub model_defaults: &'a serde_json::Map<String, Value>,
    pub owner: i32,
    pub kind: i16,
    pub subscribe_to_all_public: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum AccountRole {
    Owner,
    Administrator,
    Moderator,
    Member,
    Guest,
}

impl AccountRole {
    pub(super) fn from_id(id: i16) -> Option<Self> {
        match id {
            100 => Some(Self::Owner),
            200 => Some(Self::Administrator),
            300 => Some(Self::Moderator),
            400 => Some(Self::Member),
            600 => Some(Self::Guest),
            _ => None,
        }
    }

    pub(super) fn id(self) -> i16 {
        match self {
            Self::Owner => 100,
            Self::Administrator => 200,
            Self::Moderator => 300,
            Self::Member => 400,
            Self::Guest => 600,
        }
    }

    pub(super) fn primary_group(self) -> &'static str {
        match self {
            Self::Owner => "role:owners",
            Self::Administrator => "role:administrators",
            Self::Moderator => "role:moderators",
            Self::Member => "role:members",
            Self::Guest => "role:everyone",
        }
    }

    pub(super) fn is_admin(self) -> bool {
        matches!(self, Self::Administrator | Self::Owner)
    }
}

pub(super) struct NewProfile<'a> {
    pub realm: i32,
    pub email: &'a str,
    pub email_visibility: i16,
    pub fake_email_domain: Option<&'a str>,
    pub full_name: &'a str,
    pub password_hash: &'a str,
    pub api_key: &'a str,
    pub avatar_source: &'a str,
    pub role: AccountRole,
    pub bot: Option<BotProfile<'a>>,
}

pub(super) async fn insert(tx: &Transaction<'_>, input: NewProfile<'_>) -> Result<Row, Error> {
    let (defaults, bot_fields) = match input.bot {
        Some(bot) => (
            Some(serde_json::to_string(bot.model_defaults).expect("model defaults serialize")),
            json!({"bot_type":bot.kind,"bot_owner_id":bot.owner,"is_bot":true,"tos_version":null,
                "email_address_visibility":1,"default_all_public_streams":bot.subscribe_to_all_public}),
        ),
        None => (None, json!({})),
    };
    tx.query_one(
        "WITH allocated AS (
            SELECT nextval(pg_get_serial_sequence('zulip.zerver_userprofile', 'id')) AS id
        ), pending AS (
            SELECT jsonb_populate_record(
                NULL::zulip.zerver_userprofile,
                COALESCE($6::text::jsonb, to_jsonb(d) - 'id') || jsonb_build_object(
                    'id', allocated.id,
                    'realm_id', $1::integer,
                    'uuid', gen_random_uuid(),
                    'last_login', CURRENT_TIMESTAMP,
                    'date_joined', CURRENT_TIMESTAMP,
                    'password', $4::text,
                    'api_key', $5::text,
                    'email', COALESCE('user' || allocated.id::text || '@' || $10::text, $2::text),
                    'delivery_email', $2::text,
                    'email_address_visibility', $9::smallint,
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
                    'role', $8::smallint,
                    'long_term_idle', false,
                    'is_mirror_dummy', false,
                    'is_imported_stub', false,
                    'can_forge_sender', false,
                    'can_create_users', false,
                    'can_change_user_emails', false,
                    'rate_limits', '',
                    'default_all_public_streams', false,
                    'timezone', '',
                    'avatar_source', $11::text,
                    'avatar_version', 1,
                    'third_party_api_state', '{}'::jsonb,
                    'web_calendar', 'auto',
                    'web_font', 'auto',
                    'web_left_sidebar_show_avatars', true,
                    'web_ui_version', ''
                ) || $7::text::jsonb
            ) AS profile
            FROM zulip.zerver_realmuserdefault d CROSS JOIN allocated WHERE d.realm_id=$1
        )
        INSERT INTO zulip.zerver_userprofile
        SELECT (profile).* FROM pending
        RETURNING id, realm_id, full_name, email, delivery_email, api_key, date_joined, role, is_active,
            to_char(date_joined AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS')
              || CASE WHEN EXTRACT(MICROSECONDS FROM date_joined)::bigint % 1000000 = 0
                 THEN '' ELSE '.' || to_char(date_joined AT TIME ZONE 'UTC', 'US') END
              || '+00:00' AS created,
            to_char(date_joined AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI') || '+00:00' AS date_joined_api",
        &[&input.realm, &input.email, &input.full_name, &input.password_hash, &input.api_key,
          &defaults, &bot_fields.to_string(), &input.role.id(), &input.email_visibility,
          &input.fake_email_domain, &input.avatar_source],
    ).await
}

pub(super) async fn insert_memberships(
    tx: &Transaction<'_>,
    target: i32,
    groups: &[i64],
) -> Result<(), Error> {
    tx.execute(&postgres_sql(INSERT_MEMBERSHIPS), &[&target, &groups])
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
        &postgres_sql(INSERT_AUDIT),
        &[&realm, &actor, &target, &joined, &counts, &groups],
    )
    .await?;
    Ok(())
}

pub(super) fn person_add_event(
    target: i32,
    (email, delivery_email): (&str, &str),
    name: &str,
    (avatar_source, avatar): (&str, &str),
    joined: &str,
    role: AccountRole,
    bot: Option<(i32, i16)>,
) -> Value {
    let mut person = json!({
        "user_id":target, "email":email, "avatar_url":avatar, "avatar_source":avatar_source,
        "avatar_version":1,"full_name":name,"is_admin":role.is_admin(),"is_owner":role == AccountRole::Owner,
        "is_guest":role == AccountRole::Guest,"role":role.id(),"is_active":true,"is_imported_stub":false,
        "timezone":"","date_joined":joined,"delivery_email":delivery_email,"is_bot":bot.is_some(),
    });
    if let Some((owner, kind)) = bot {
        person["bot_type"] = json!(kind);
        person["bot_owner_id"] = json!(owner);
    } else {
        person["profile_data"] = json!({});
    }
    json!({"person":person,"inaccessible_user":false,"type":"realm_user","op":"add"})
}

pub(super) fn inaccessible_person_event(target: i32, email: &str, avatar: &str) -> Value {
    json!({
        "type":"realm_user", "op":"add", "inaccessible_user":true,
        "person":{
            "user_id":target, "email":email, "delivery_email":null, "avatar_url":avatar,
            "avatar_version":1, "full_name":"Unknown user", "is_admin":false, "is_owner":false,
            "is_guest":false, "role":AccountRole::Member.id(), "is_bot":false, "is_active":true,
            "timezone":"", "date_joined":"1970-01-01T00:00:00+00:00", "profile_data":{},
            "is_imported_stub":false,
        },
    })
}
