use std::{
    collections::HashSet,
    error::Error,
    fs,
    sync::Arc,
    time::{Duration, SystemTime},
};

use axum::http::{HeaderMap, HeaderValue, header};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use hmac::Mac;
use rand::distr::{Alphanumeric, SampleString};
use serde_json::Value;
use tokio_postgres::{Client, Transaction};

use crate::django_signing::{
    SESSION_SALT, decode_session_payload, derive_key, mac, sign_session_payload,
};

use super::{
    SessionConfig, csrf, database::Database, oauth_video_call::Provider,
    user_settings_write::UserCache,
};

mod cache;
pub(super) use cache::SessionCache;

fn session_user_id(session: &Value) -> Option<i32> {
    match session.get("_auth_user_id")? {
        Value::String(id) => id.parse::<i32>().ok(),
        value => i32::try_from(value.as_i64()?).ok(),
    }
}

const BIGBLUEBUTTON_SALT: &[u8] = b"django.core.signing.Signersigner";
const PASSWORD_RESET_SALT: &[u8] = b"django.contrib.auth.tokens.PasswordResetTokenGenerator";
const UPLOAD_SALT: &[u8] = b"user_uploads_signer";
const AUTH_SALT: &[u8] = b"django.contrib.auth.models.AbstractBaseUser.get_session_auth_hash";
pub(super) const EMAIL_BACKEND: &str = "zproject.backends.EmailAuthBackend";
const CSRF_COOKIE_AGE: u64 = 31_449_600;

pub(super) enum LogoutMode {
    Staged,
    Native,
}

pub(super) struct RevokedSession {
    pub key: String,
    pub call_credentials: Option<ClearedCallCredentials>,
}

pub(super) struct ClearedCallCredentials {
    pub actor: i32,
    pub realm: i32,
    pub cache: UserCache,
    pub providers: Vec<Provider>,
}

pub(super) struct Sessions {
    signing_key: [u8; 32],
    bigbluebutton_key: [u8; 32],
    upload_key: [u8; 32],
    pub(super) password_reset_key: [u8; 32],
    auth_key: [u8; 32],
    backends: HashSet<String>,
    cookie_name: String,
    csrf_cookie_name: String,
}

pub(super) struct SessionUser {
    pub id: i32,
    pub realm_id: i32,
    pub rate_limits: String,
    pub subdomain: String,
    pub active: bool,
    pub realm_deactivated: bool,
    pub bot_type: Option<i16>,
    pub is_bot: bool,
}

pub(super) enum SessionLookup {
    User(SessionUser, Arc<Client>),
    Anonymous { clear_cookie: bool },
}

pub(super) struct CurrentSession<'a> {
    key: &'a str,
    data: Value,
}

pub(super) struct NewSession {
    pub cookies: [HeaderValue; 2],
    cached: Option<cache::PreparedSessionCache>,
}

impl NewSession {
    pub(super) async fn cache_after_commit(self) -> [HeaderValue; 2] {
        if let Some(cached) = self.cached
            && let Err(error) = cached.store().await
        {
            eprintln!("Error saving browser session to cache: {error}");
        }
        self.cookies
    }
}

impl Sessions {
    pub(super) fn new(config: SessionConfig<'_>) -> Result<Self, Box<dyn Error>> {
        let secret = fs::read_to_string(config.secret_file)?;
        let secret = secret.trim_end_matches(['\r', '\n']);
        let backends: HashSet<String> = serde_json::from_str(config.backends)?;
        if secret.is_empty() || backends.is_empty() {
            return Err(
                "Django session authentication requires a secret and allowed backends".into(),
            );
        }
        for name in [config.cookie_name, config.csrf_cookie_name] {
            if name.is_empty()
                || !name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
            {
                return Err("Invalid Django cookie name".into());
            }
        }
        if config.cookie_name == config.csrf_cookie_name {
            return Err("Session and CSRF cookie names must differ".into());
        }
        Ok(Self {
            signing_key: derive_key(SESSION_SALT, secret),
            bigbluebutton_key: derive_key(BIGBLUEBUTTON_SALT, secret),
            upload_key: derive_key(UPLOAD_SALT, secret),
            password_reset_key: derive_key(PASSWORD_RESET_SALT, secret),
            auth_key: derive_key(AUTH_SALT, secret),
            backends,
            cookie_name: config.cookie_name.to_owned(),
            csrf_cookie_name: config.csrf_cookie_name.to_owned(),
        })
    }

    pub(super) fn sign_bigbluebutton(&self, value: &str) -> String {
        URL_SAFE_NO_PAD.encode(
            mac(&self.bigbluebutton_key, value.as_bytes())
                .finalize()
                .into_bytes(),
        )
    }

    pub(super) fn sign_upload(&self, value: &str) -> String {
        URL_SAFE_NO_PAD.encode(
            mac(&self.upload_key, value.as_bytes())
                .finalize()
                .into_bytes(),
        )
    }

    pub(super) async fn lookup(
        &self,
        database: &Database,
        headers: &HeaderMap,
    ) -> Result<SessionLookup, Box<dyn Error + Send + Sync>> {
        let anonymous = SessionLookup::Anonymous {
            clear_cookie: false,
        };
        let expired = SessionLookup::Anonymous { clear_cookie: true };
        let Some(key) = cookie(headers, &self.cookie_name) else {
            return Ok(anonymous);
        };
        if !valid_session_key(key) {
            return Ok(expired);
        }
        let db = database.client().await?;
        let Some(row) = db
            .query_opt(
                "SELECT session_data FROM zulip.django_session
             WHERE session_key = $1 AND expire_date > statement_timestamp()",
                &[&key],
            )
            .await?
        else {
            return Ok(expired);
        };
        let Some(session) = self.decode(row.try_get("session_data")?) else {
            return Ok(anonymous);
        };
        let auth = session.get("_auth_user_backend").and_then(Value::as_str);
        let user = session_user_id(&session);
        let (Some(backend), Some(id)) = (auth, user) else {
            return Ok(anonymous);
        };
        if !self.backends.contains(backend) {
            return Ok(anonymous);
        }
        let Some(row) = db
            .query_opt(
                "SELECT u.realm_id, u.password, u.is_active, u.bot_type, u.is_bot,
                    u.rate_limits, r.string_id, r.deactivated
             FROM zulip.zerver_userprofile AS u
             JOIN zulip.zerver_realm AS r ON r.id = u.realm_id WHERE u.id = $1",
                &[&id],
            )
            .await?
        else {
            return Ok(anonymous);
        };
        let password: &str = row.try_get("password")?;
        if !self.matches_user_hash(&session, password) {
            return Ok(expired);
        }
        Ok(SessionLookup::User(
            SessionUser {
                id,
                realm_id: row.try_get("realm_id")?,
                rate_limits: row.try_get("rate_limits")?,
                subdomain: row.try_get("string_id")?,
                active: row.try_get("is_active")?,
                realm_deactivated: row.try_get("deactivated")?,
                bot_type: row.try_get("bot_type")?,
                is_bot: row.try_get("is_bot")?,
            },
            db,
        ))
    }

    pub(super) fn signed_user_id(&self, signed: &str) -> Option<i32> {
        session_user_id(&self.decode(signed)?)
    }

    fn matches_user_hash(&self, session: &Value, password: &str) -> bool {
        session
            .get("_auth_user_hash")
            .and_then(Value::as_str)
            .and_then(hex_digest)
            .is_some_and(|hash| {
                mac(&self.auth_key, password.as_bytes())
                    .verify_slice(&hash)
                    .is_ok()
            })
    }

    pub(super) async fn lock_current_session<'a>(
        &self,
        tx: &Transaction<'_>,
        headers: &'a HeaderMap,
        user: i32,
    ) -> Result<Option<CurrentSession<'a>>, tokio_postgres::Error> {
        let Some(key) = cookie(headers, &self.cookie_name).filter(|key| valid_session_key(key))
        else {
            return Ok(None);
        };
        let Some(row) = tx
            .query_opt(
                "SELECT session_data FROM zulip.django_session
             WHERE session_key=$1 AND expire_date>statement_timestamp() FOR UPDATE",
                &[&key],
            )
            .await?
        else {
            return Ok(None);
        };
        Ok(self
            .decode(row.try_get("session_data")?)
            .filter(|data| session_user_id(data) == Some(user))
            .map(|data| CurrentSession { key, data }))
    }

    pub(super) fn current_session_matches_password(
        &self,
        session: &CurrentSession<'_>,
        password: &str,
    ) -> bool {
        self.matches_user_hash(&session.data, password)
    }

    pub(super) async fn record_current_session_factor(
        &self,
        tx: &Transaction<'_>,
        mut session: CurrentSession<'_>,
        device: Option<String>,
    ) -> Result<(), Box<dyn Error + Send + Sync>> {
        if let Some(device) = device {
            session.data["otp_device_id"] = Value::String(device);
        } else if let Some(data) = session.data.as_object_mut() {
            data.remove("otp_device_id");
        }
        let payload = serde_json::to_vec(&session.data)?;
        let now = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)?
            .as_secs();
        let signed = sign_session_payload(&self.signing_key, &payload, now, false);
        tx.execute(
            "UPDATE zulip.django_session SET session_data=$2 WHERE session_key=$1",
            &[&session.key, &signed],
        )
        .await?;
        Ok(())
    }

    pub(super) async fn revoke_session(
        &self,
        tx: &Transaction<'_>,
        headers: &HeaderMap,
        realm: &str,
        revocable_backends: &[&str],
        mode: LogoutMode,
    ) -> Result<Option<RevokedSession>, tokio_postgres::Error> {
        let Some(key) = cookie(headers, &self.cookie_name).filter(|key| valid_session_key(key))
        else {
            return Ok(None);
        };
        let Some(row) = tx
            .query_opt(
                "SELECT session_data FROM zulip.django_session
                 WHERE session_key = $1 AND expire_date > statement_timestamp() FOR UPDATE",
                &[&key],
            )
            .await?
        else {
            return Ok(None);
        };
        let Some(session) = self.decode(row.try_get("session_data")?) else {
            return Ok(None);
        };
        let Some(backend) = session.get("_auth_user_backend").and_then(Value::as_str) else {
            return Ok(None);
        };
        if !self.allows_backend(backend)
            || !revocable_backends.contains(&backend)
            || session.get("social_auth_backend").is_some()
        {
            return Ok(None);
        }
        let Some(id) = session_user_id(&session) else {
            return Ok(None);
        };
        let providers = Provider::ALL.map(Provider::slug);
        let Some(actor) = tx
            .query_opt(
                "SELECT u.password, u.realm_id, u.email, u.delivery_email, u.api_key,
                    ARRAY(SELECT provider FROM unnest($3::text[]) WITH ORDINALITY AS p(provider, position)
                    WHERE u.third_party_api_state ->> provider IS NOT NULL ORDER BY position) AS credentials
                 FROM zulip.zerver_userprofile u
                 JOIN zulip.zerver_realm r ON r.id = u.realm_id
                 WHERE u.id = $1 AND r.string_id = $2 AND u.is_active AND NOT u.is_bot
                   AND NOT r.deactivated
                 FOR UPDATE OF u",
                &[&id, &realm, &providers.as_slice()],
            )
            .await?
        else {
            return Ok(None);
        };
        if !self.matches_user_hash(&session, actor.try_get("password")?) {
            return Ok(None);
        }
        let present: Vec<String> = actor.try_get("credentials")?;
        let call_credentials = if present.is_empty() {
            None
        } else {
            if matches!(mode, LogoutMode::Staged) {
                return Ok(None);
            }
            let updates: serde_json::Map<_, _> = present
                .iter()
                .map(|slug| (slug.clone(), Value::Null))
                .collect();
            let realm: i32 = actor.try_get("realm_id")?;
            tx.execute(
                "UPDATE zulip.zerver_userprofile
                 SET third_party_api_state = third_party_api_state || $2::text::jsonb WHERE id = $1",
                &[&id, &Value::Object(updates).to_string()],
            ).await?;
            Some(ClearedCallCredentials {
                actor: id,
                realm,
                cache: UserCache::from_keys(UserCache::profile_keys(
                    id,
                    realm,
                    actor.try_get("email")?,
                    actor.try_get("delivery_email")?,
                    actor.try_get("api_key")?,
                )),
                providers: Provider::ALL
                    .into_iter()
                    .filter(|provider| present.iter().any(|slug| slug == provider.slug()))
                    .collect(),
            })
        };
        tx.execute(
            "DELETE FROM zulip.django_session WHERE session_key = $1",
            &[&key],
        )
        .await?;
        Ok(Some(RevokedSession {
            key: key.to_owned(),
            call_credentials,
        }))
    }

    fn decode(&self, signed: &str) -> Option<Value> {
        let json = decode_session_payload(&self.signing_key, signed)?;
        serde_json::from_slice(&json).ok()
    }

    pub(super) fn allows_backend(&self, backend: &str) -> bool {
        self.backends.contains(backend)
    }

    pub(super) async fn new_authenticated_session(
        &self,
        tx: &tokio_postgres::Transaction<'_>,
        user_id: i32,
        password: &str,
        backend: &str,
        age: u32,
        cache: Option<&SessionCache>,
    ) -> Result<Option<NewSession>, tokio_postgres::Error> {
        self.create_session(tx, user_id, (password, backend), (age, cache), None)
            .await
    }

    pub(super) async fn new_verified_session(
        &self,
        tx: &tokio_postgres::Transaction<'_>,
        user_id: i32,
        password: &str,
        backend: &str,
        age: u32,
        device: &str,
    ) -> Result<Option<NewSession>, tokio_postgres::Error> {
        self.create_session(tx, user_id, (password, backend), (age, None), Some(device))
            .await
    }

    async fn create_session(
        &self,
        tx: &tokio_postgres::Transaction<'_>,
        user_id: i32,
        (password, backend): (&str, &str),
        (age, cache): (u32, Option<&SessionCache>),
        device: Option<&str>,
    ) -> Result<Option<NewSession>, tokio_postgres::Error> {
        use std::fmt::Write as _;

        const SESSION_CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";

        let now = SystemTime::now();
        let timestamp = now
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system time after epoch");
        let mut auth = String::with_capacity(64);
        for byte in mac(&self.auth_key, password.as_bytes())
            .finalize()
            .into_bytes()
        {
            write!(&mut auth, "{byte:02x}").expect("writing to String is infallible");
        }
        let id = user_id.to_string();
        let fields = [
            ("_auth_user_id", id.as_str()),
            ("_auth_user_backend", backend),
            ("_auth_user_hash", auth.as_str()),
        ];
        let mut data = fields
            .into_iter()
            .collect::<std::collections::BTreeMap<_, _>>();
        if let Some(device) = device {
            data.insert("otp_device_id", device);
        }
        let data = serde_json::to_vec(&data).expect("session fields serialize");
        let data = sign_session_payload(&self.signing_key, &data, timestamp.as_secs(), false);
        let expiry = now + Duration::from_secs(u64::from(age));
        for _ in 0..8 {
            let key: String = (0..32)
                .map(|_| char::from(SESSION_CHARS[rand::random_range(0..SESSION_CHARS.len())]))
                .collect();
            if let Some(cache) = cache {
                match cache.contains(&key).await {
                    Ok(true) => continue,
                    Ok(false) => {}
                    Err(error) => {
                        eprintln!("Error checking a browser session cache key: {error}");
                        return Ok(None);
                    }
                }
            }
            if tx
                .execute(
                    "INSERT INTO zulip.django_session (session_key,session_data,expire_date)
                 VALUES ($1,$2,$3) ON CONFLICT (session_key) DO NOTHING",
                    &[&key, &data, &expiry],
                )
                .await?
                == 1
            {
                let name = &self.cookie_name;
                let secure = secure_attribute(name);
                let expires = httpdate::fmt_http_date(expiry);
                let cookie = HeaderValue::try_from(format!(
                    "{name}={key}; expires={expires}; HttpOnly; Max-Age={age}; Path=/; SameSite=Lax{secure}"
                )).expect("validated session attributes");
                return Ok(Some(NewSession {
                    cookies: [cookie, self.new_csrf_cookie(now)],
                    cached: cache.map(|cache| cache.prepare(&key, fields, age, expiry)),
                }));
            }
        }
        Ok(None)
    }

    pub(super) fn has_only_csrf_cookie(&self, headers: &HeaderMap) -> bool {
        let mut cookies = headers.get_all(header::COOKIE).iter();
        cookies
            .next()
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| {
                !value.contains(';')
                    && value
                        .split_once('=')
                        .is_some_and(|(name, _)| name.trim() == self.csrf_cookie_name)
            })
            && cookies.next().is_none()
    }

    pub(super) fn delete_cookie_header(&self) -> HeaderValue {
        let name = &self.cookie_name;
        let secure = secure_attribute(name);
        HeaderValue::try_from(format!(
            "{name}=\"\"; expires=Thu, 01 Jan 1970 00:00:00 GMT; Max-Age=0; Path=/; SameSite=Lax{secure}"
        )).expect("validated session cookie name")
    }

    pub(super) fn csrf_cookie<'a>(&self, headers: &'a HeaderMap) -> Option<&'a str> {
        cookie(headers, &self.csrf_cookie_name)
    }

    pub(super) fn has_session_cookie(&self, headers: &HeaderMap) -> bool {
        cookie(headers, &self.cookie_name).is_some()
    }

    pub(super) fn unique_csrf_cookie<'a>(&self, headers: &'a HeaderMap) -> Option<&'a str> {
        let mut values = headers
            .get(header::COOKIE)?
            .to_str()
            .ok()?
            .split(';')
            .filter_map(|pair| pair.split_once('='))
            .filter(|(name, _)| name.trim() == self.csrf_cookie_name)
            .map(|(_, value)| value.trim());
        let value = values.next()?;
        values.next().is_none().then_some(value)
    }

    // Django replaces a malformed CSRF cookie even on safe methods.
    pub(super) fn refresh_csrf_cookie(&self, headers: &HeaderMap) -> Option<HeaderValue> {
        let value = cookie(headers, &self.csrf_cookie_name)?;
        if csrf::token_format(value).is_ok() {
            return None;
        }
        Some(self.new_csrf_cookie(SystemTime::now()))
    }

    fn new_csrf_cookie(&self, now: SystemTime) -> HeaderValue {
        let token = Alphanumeric.sample_string(&mut rand::rng(), 32);
        self.csrf_cookie_header(&token, now)
    }

    pub(super) fn csrf_cookie_header(&self, token: &str, now: SystemTime) -> HeaderValue {
        let name = &self.csrf_cookie_name;
        let expires = httpdate::fmt_http_date(now + Duration::from_secs(CSRF_COOKIE_AGE));
        let secure = secure_attribute(name);
        HeaderValue::try_from(format!(
            "{name}={token}; expires={expires}; HttpOnly; Max-Age={CSRF_COOKIE_AGE}; Path=/; SameSite=Lax{secure}"
        )).expect("validated CSRF cookie name")
    }
}

fn secure_attribute(name: &str) -> &'static str {
    if name.starts_with("__Host-") || name.starts_with("__Secure-") {
        "; Secure"
    } else {
        ""
    }
}

pub(super) fn cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|part| part.split_once('='))
        .filter(|(key, _)| key.trim() == name)
        .map(|(_, value)| {
            let value = value.trim();
            value
                .strip_prefix('"')
                .and_then(|value| value.strip_suffix('"'))
                .unwrap_or(value)
        })
        .next_back()
}

fn valid_session_key(key: &str) -> bool {
    (8..=40).contains(&key.len()) && key.bytes().all(|byte| byte.is_ascii_alphanumeric())
}

fn hex_digest(value: &str) -> Option<[u8; 32]> {
    if value.len() != 64
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return None;
    }
    let mut digest = [0; 32];
    for (index, output) in digest.iter_mut().enumerate() {
        let offset = index * 2;
        *output = u8::from_str_radix(&value[offset..offset + 2], 16).ok()?;
    }
    Some(digest)
}
