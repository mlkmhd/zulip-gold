use std::{
    io,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio_postgres::{Client, Error, Transaction};

use super::{
    api_key_write::CacheManifest, form::Form, push_secret_box, push_test, realm_write::RealmWrite,
    user_settings_write::UserCache,
};

pub(super) const PATH: &str = "/api/v1/mobile_push/e2ee/test_notification";
pub(super) const SESSION_PATH: &str = "/json/mobile_push/e2ee/test_notification";
pub(super) const FIELDS: &[&str] = &["client", "device_id"];
const RECENT_KEY: &str = "push_notifications_recently_working_ts";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FilePolicy {
    redis_url: String,
    redis_prefix: String,
    profile_cache_manifest: PathBuf,
}

pub struct Policy {
    pub(super) cache: CacheManifest,
    redis: redis::Client,
    redis_key: String,
}

impl Policy {
    pub fn from_file(path: &Path) -> io::Result<Self> {
        let file: FilePolicy = serde_json::from_slice(&std::fs::read(path)?)?;
        Self::new(
            &file.redis_url,
            &file.redis_prefix,
            &file.profile_cache_manifest,
        )
    }

    pub fn new(
        redis_url: &str,
        redis_prefix: &str,
        profile_cache_manifest: &Path,
    ) -> io::Result<Self> {
        let redis = redis::Client::open(redis_url).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidData, "Invalid push status Redis URL")
        })?;
        let cache = CacheManifest::load(profile_cache_manifest)?;
        Ok(Self {
            cache,
            redis,
            redis_key: format!("{redis_prefix}{RECENT_KEY}"),
        })
    }

    pub(super) async fn record_recent(
        &self,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let mut connection = self.redis.get_multiplexed_async_connection().await?;
        let seconds = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs_f64();
        redis::cmd("SET")
            .arg(&self.redis_key)
            .arg(seconds)
            .arg("EX")
            .arg(86400)
            .query_async::<()>(&mut connection)
            .await?;
        Ok(())
    }
}

pub(super) struct Input {
    selected: Option<i64>,
}

impl Input {
    pub(super) fn from_form(form: &Form) -> Option<Self> {
        if form.value("method").is_some() {
            return None;
        }
        let selected = match form.value("device_id") {
            Some(value) => Some(serde_json::from_str::<i64>(value).ok()?),
            None => None,
        };
        Some(Self { selected })
    }
}

pub(super) enum Prepared {
    Empty,
    Bouncer { payload: Value, sent: usize },
}

pub(super) async fn prepare(
    db: &Client,
    bouncer: &push_test::Policy,
    input: &Input,
    actor: i32,
    realm: i32,
) -> Result<Option<Prepared>, Error> {
    let Some(url) = bouncer.realm_url(realm) else {
        return Ok(None);
    };
    let Some(profile) = db
        .query_opt(
            "SELECT r.uuid::text,r.name,trunc(extract(epoch FROM clock_timestamp()))::bigint AS now
         FROM zulip.zerver_realm r JOIN zulip.zerver_userprofile u ON u.realm_id=r.id
         WHERE r.id=$2 AND u.id=$1 AND u.is_active AND NOT u.is_bot AND NOT r.deactivated",
            &[&actor, &realm],
        )
        .await?
    else {
        return Ok(None);
    };
    let rows = db
        .query(
            "SELECT push_key, push_key_id, push_token_id, push_token_kind
         FROM zulip.zerver_device WHERE user_id=$1 AND ($2::bigint IS NULL OR id=$2)
             AND push_token_id IS NOT NULL ORDER BY id LIMIT 1001",
            &[&actor, &input.selected],
        )
        .await?;
    if rows.is_empty() {
        return Ok(Some(Prepared::Empty));
    }
    if rows.len() > 1000 {
        return Ok(None);
    }
    let claim = serde_json::to_vec(
        &json!({"realm_url":url,"realm_name":profile.try_get::<_,&str>(1)?,
        "user_id":actor,"type":"test","time":profile.try_get::<_,i64>(2)?}),
    )
    .expect("push payload serializes");
    let mut batch = Vec::with_capacity(rows.len());
    for row in rows {
        let (Some(key), Some(key_id), Some(token), Some(kind)) = (
            row.try_get::<_, Option<&[u8]>>(0)?,
            row.try_get::<_, Option<i64>>(1)?,
            row.try_get::<_, Option<i64>>(2)?,
            row.try_get::<_, Option<&str>>(3)?,
        ) else {
            return Ok(None);
        };
        let Some(encrypted) = push_secret_box::encrypt(&claim, key) else {
            return Ok(None);
        };
        let token = STANDARD.encode(token.to_be_bytes());
        let data = match kind {
            "apns" => {
                json!({"token_id":token,"http_headers":{"apns_priority":10,"apns_push_type":"alert"},
                "payload":{"push_key_id":key_id,"encrypted_data":encrypted,"aps":{
                    "mutable-content":1,"alert":{"title":"New notification"},"sound":"default"}}})
            }
            "fcm" => json!({"token_id":token,"fcm_priority":"high",
                "payload":{"push_key_id":key_id,"encrypted_data":encrypted}}),
            _ => return Ok(None),
        };
        batch.push(data);
    }
    let sent = batch.len();
    Ok(Some(Prepared::Bouncer {
        payload: json!({"realm_uuid":profile.try_get::<_,&str>(0)?,"push_requests":batch}),
        sent,
    }))
}

#[derive(Deserialize)]
struct BouncerResult {
    android_successfully_sent_count: i64,
    apple_successfully_sent_count: i64,
    delete_token_ids: Vec<String>,
    realm_push_status: PushStatus,
}

#[derive(Deserialize)]
struct PushStatus {
    can_push: bool,
    expected_end_timestamp: Option<i64>,
}

pub(super) enum ResultKind {
    Success(Effects),
    RealmDisabled,
    Error(Failure),
}

pub(super) struct Effects {
    pub ids: Vec<i64>,
    total: i64,
    status: PushStatus,
    pub all_deleted: bool,
}

pub(super) async fn request(bouncer: &push_test::Policy, prepared: Prepared) -> ResultKind {
    let Prepared::Bouncer { payload, sent } = prepared else {
        return ResultKind::Error(Failure::NoActive);
    };
    let Ok((status, bytes)) = bouncer.post("push/e2ee/notify", payload).await else {
        return ResultKind::Error(Failure::Network);
    };
    if status >= 500 {
        return ResultKind::Error(Failure::BouncerServer);
    }
    if status >= 400 {
        let Ok(data) = serde_json::from_slice::<Value>(&bytes) else {
            return ResultKind::Error(Failure::InvalidData);
        };
        return match data.get("code").and_then(Value::as_str) {
            Some("MISSING_REMOTE_REALM" | "PUSH_NOTIFICATIONS_DISALLOWED") => {
                ResultKind::RealmDisabled
            }
            Some("INVALID_ZULIP_SERVER") => ResultKind::Error(Failure::AdminAction),
            _ => match data.get("msg").and_then(Value::as_str) {
                Some(message) => ResultKind::Error(Failure::Client(message.to_owned())),
                None => ResultKind::Error(Failure::InvalidData),
            },
        };
    }
    if status != 200 {
        return ResultKind::Error(Failure::AdminAction);
    }
    let Ok(result) = serde_json::from_slice::<BouncerResult>(&bytes) else {
        return ResultKind::Error(Failure::InvalidData);
    };
    let Some(total) = result
        .apple_successfully_sent_count
        .checked_add(result.android_successfully_sent_count)
    else {
        return ResultKind::Error(Failure::InvalidData);
    };
    let Some(ids) = result
        .delete_token_ids
        .iter()
        .map(|value| {
            STANDARD
                .decode(value)
                .ok()?
                .try_into()
                .ok()
                .map(i64::from_be_bytes)
        })
        .collect::<Option<Vec<_>>>()
    else {
        return ResultKind::Error(Failure::InvalidData);
    };
    let all_deleted = ids.len() == sent;
    ResultKind::Success(Effects {
        ids,
        total,
        status: result.realm_push_status,
        all_deleted,
    })
}

pub(super) struct Writes<'a> {
    pub transaction: Transaction<'a>,
    pub cleared: Vec<i64>,
    pub realm_updates: Vec<Value>,
    pub cache: Option<(UserCache, Vec<i32>)>,
    pub recent: bool,
}

pub(super) async fn write<'a>(
    transaction: Transaction<'a>,
    manifest: &CacheManifest,
    actor: i32,
    realm: i32,
    result: Option<Effects>,
) -> Result<Writes<'a>, Error> {
    let write = RealmWrite::lock(transaction, actor, realm).await?;
    let tx = &write.transaction;
    let cleared = if let Some(result) = &result
        && !result.ids.is_empty()
    {
        tx.query(
            "WITH updated AS (UPDATE zulip.zerver_device SET push_token_id=NULL
             WHERE user_id=$1 AND push_token_id=ANY($2) RETURNING id)
             SELECT id FROM updated ORDER BY id",
            &[&actor, &result.ids],
        )
        .await?
        .iter()
        .map(|row| row.try_get(0))
        .collect::<Result<_, _>>()?
    } else {
        Vec::new()
    };
    if let Some(result) = &result
        && result.total != 0
    {
        tx.execute(
            "WITH moment AS (SELECT clock_timestamp() AS now),
                  bucket AS (SELECT now, date_trunc('day',now,'UTC') AS floor FROM moment)
             INSERT INTO zulip.analytics_realmcount(realm_id,property,subgroup,end_time,value)
             SELECT $1,'mobile_pushes_sent::day',NULL,
                    CASE WHEN now=floor THEN floor ELSE floor + interval '24 hours' END,
                    $2::bigint::integer FROM bucket
             ON CONFLICT (realm_id, property, end_time) WHERE subgroup IS NULL
             DO UPDATE SET value=analytics_realmcount.value+excluded.value",
            &[&realm, &result.total],
        )
        .await?;
    }
    let status = result.map_or(
        PushStatus {
            can_push: false,
            expected_end_timestamp: None,
        },
        |result| result.status,
    );
    let old = tx.query_one(
        "SELECT push_notifications_enabled, trunc(extract(epoch from push_notifications_enabled_end_timestamp))::bigint
         FROM zulip.zerver_realm WHERE id=$1", &[&realm],
    ).await?;
    let enabled: bool = old.try_get(0)?;
    let end: Option<i64> = old.try_get(1)?;
    let mut realm_updates = Vec::new();
    if enabled != status.can_push {
        tx.execute(
            "UPDATE zulip.zerver_realm SET push_notifications_enabled=$2 WHERE id=$1",
            &[&realm, &status.can_push],
        )
        .await?;
        realm_update(
            &write,
            &mut realm_updates,
            "push_notifications_enabled",
            json!(enabled),
            json!(status.can_push),
        )
        .await?;
    }
    if end != status.expected_end_timestamp {
        tx.execute("UPDATE zulip.zerver_realm SET push_notifications_enabled_end_timestamp=to_timestamp($2::bigint::double precision) WHERE id=$1", &[&realm,&status.expected_end_timestamp]).await?;
        realm_update(
            &write,
            &mut realm_updates,
            "push_notifications_enabled_end_timestamp",
            json!(end),
            json!(status.expected_end_timestamp),
        )
        .await?;
    }
    let cache = if realm_updates.is_empty() {
        None
    } else {
        manifest.realm_profiles(tx, realm).await?
    };
    Ok(Writes {
        transaction: write.transaction,
        cleared,
        realm_updates,
        cache,
        recent: status.can_push,
    })
}

async fn realm_update(
    write: &RealmWrite<'_>,
    events: &mut Vec<Value>,
    property: &str,
    old: Value,
    new: Value,
) -> Result<(), Error> {
    write
        .audit_as(207, json!({"property":property,"1":old,"2":new}), None)
        .await?;
    events.push(json!({"type":"realm","op":"update","property":property,"value":new}));
    Ok(())
}

pub(super) enum Failure {
    NoActive,
    Network,
    BouncerServer,
    AdminAction,
    Client(String),
    InvalidData,
}

impl Failure {
    pub(super) fn details(&self) -> (StatusCode, &'static str, &'static str) {
        match self {
            Self::NoActive => (
                StatusCode::BAD_REQUEST,
                "NO_ACTIVE_PUSH_DEVICE",
                "No active registered push device",
            ),
            Self::Network => (
                StatusCode::BAD_GATEWAY,
                "FAILED_TO_CONNECT_BOUNCER",
                "Network error while connecting to Zulip push notification service.",
            ),
            Self::BouncerServer => (
                StatusCode::BAD_GATEWAY,
                "INTERNAL_SERVER_ERROR_ON_BOUNCER",
                "Internal server error on Zulip push notification service, retry later.",
            ),
            Self::AdminAction => (
                StatusCode::FORBIDDEN,
                "ADMIN_ACTION_REQUIRED",
                "Push notification configuration issue on server, contact the server administrator or retry later.",
            ),
            Self::Client(_) => (StatusCode::BAD_REQUEST, "BAD_REQUEST", ""),
            Self::InvalidData => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL_SERVER_ERROR",
                "Internal server error",
            ),
        }
    }
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let target = if browser {
        "@zulip_django_push_e2ee_test_web"
    } else {
        "@zulip_django_push_e2ee_test_api"
    };
    (StatusCode::NOT_IMPLEMENTED, [("x-accel-redirect", target)]).into_response()
}
