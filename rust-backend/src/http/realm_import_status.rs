//! Read the status of an organization import started through the registration flow.

use std::{
    collections::HashMap,
    error::Error,
    path::{Path, PathBuf},
    sync::{Arc, LazyLock},
};

use axum::{
    Router,
    extract::{Path as RoutePath, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use regex::{Captures, Regex};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio_postgres::Transaction;

use super::{
    database::Database, local_storage::LocalStorage, locale::Locales, password_reset_link,
    video_call_create::origin,
};

mod owner_form;

const ROUTE: &str = "/json/realm/import/status/{confirmation_key}";
const CONFIRMATION: &str = "SELECT r.id, r.string_id, r.email, r.created_realm_id,
        r.data_import_metadata::text AS metadata
    FROM zulip.confirmation_confirmation c
    JOIN zulip.django_content_type t ON t.id=c.content_type_id
    JOIN zulip.zerver_preregistrationrealm r ON r.id=c.object_id
    WHERE c.confirmation_key=$1 AND c.type=7 AND t.app_label='zerver' AND t.model='preregistrationrealm'
        AND (c.expiry_date IS NULL OR c.expiry_date >= statement_timestamp()) AND r.status<>2
    FOR NO KEY UPDATE OF r";
static ADDRESS_ERROR_FIELDS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\{(count|support_email|emails)\}").expect("valid import error placeholders")
});
const ADDRESS_ERROR: &str = "{count} Slack user has an invalid email address. Correct it in Slack, then start the import again. If you can't correct it, contact {support_email} for help. Invalid address: {emails}";
const ADDRESSES_ERROR: &str = "{count} Slack users have invalid email addresses. Correct them in Slack, then start the import again. If you can't correct them, contact {support_email} for help. Invalid addresses: {emails}";
const CONVERTING: &str = "Converting Slack data… This may take a while. If you close this tab, you can return here from the “Complete registration” link in your email.";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    canonical_origin: String,
    #[serde(default)]
    organization_origins: HashMap<i32, String>,
    local_uploads: Option<PathBuf>,
    password_reset_secret_file: Option<PathBuf>,
    support_email: Option<String>,
    owner_selection: Option<owner_form::Settings>,
}

struct ImportStatus {
    host: HeaderValue,
    organization_origins: HashMap<i32, String>,
    local_uploads: Option<Arc<LocalStorage>>,
    locales: Locales,
    password_reset_key: Option<[u8; 32]>,
    support_email: Option<String>,
    owner_selection: Option<owner_form::Settings>,
    database: Database,
}

enum ResultStatus {
    Success {
        status: String,
        redirect: Option<String>,
        localize: bool,
    },
    Unauthenticated,
    Fallback,
}

impl ResultStatus {
    fn success(status: impl Into<String>) -> Self {
        Self::Success {
            status: status.into(),
            redirect: None,
            localize: true,
        }
    }

    fn stored(status: impl Into<String>, redirect: Option<String>) -> Self {
        Self::Success {
            status: status.into(),
            redirect,
            localize: false,
        }
    }

    fn redirect(status: impl Into<String>, location: String) -> Self {
        Self::Success {
            status: status.into(),
            redirect: Some(location),
            localize: true,
        }
    }
}

pub async fn router(
    config_path: &Path,
    locale_dir: &Path,
    database: &str,
) -> Result<Router, Box<dyn Error>> {
    let config: Config = serde_json::from_slice(&std::fs::read(config_path)?)?;
    let valid =
        |value: &str| value.starts_with("https://") && origin(value).as_deref() == Some(value);
    if !valid(&config.canonical_origin)
        || config
            .organization_origins
            .values()
            .any(|value| !valid(value))
    {
        return Err("Realm import status requires canonical HTTPS origins".into());
    }
    if config
        .support_email
        .as_deref()
        .is_some_and(|email| !super::invite_resend::simple_address(email))
    {
        return Err("Expected a valid realm import support email address".into());
    }
    let local_uploads = config
        .local_uploads
        .as_deref()
        .map(LocalStorage::open)
        .transpose()?
        .map(Arc::new);
    let password_reset_key = config
        .password_reset_secret_file
        .map(|path| {
            let secret = std::fs::read_to_string(path)?;
            let secret = secret.trim_end_matches(['\r', '\n']);
            if secret.is_empty() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "Empty password reset secret",
                ));
            }
            Ok(password_reset_link::key(secret))
        })
        .transpose()?;
    if config
        .owner_selection
        .as_ref()
        .is_some_and(|policy| !policy.valid())
    {
        return Err("Invalid realm import owner selection CSRF policy".into());
    }
    let state = Arc::new(ImportStatus {
        host: HeaderValue::from_str(config.canonical_origin.trim_start_matches("https://"))?,
        organization_origins: config.organization_origins,
        local_uploads,
        locales: Locales::load(locale_dir)?,
        password_reset_key,
        support_email: config.support_email,
        owner_selection: config.owner_selection,
        database: Database::connect(database, false).await?,
    });
    Ok(Router::new()
        .route(ROUTE, get(status).fallback(fallback))
        .route(
            owner_form::ROUTE,
            get(owner_form::get)
                .post(owner_form::post)
                .fallback(fallback),
        )
        .with_state(state))
}

impl ImportStatus {
    fn accepts_origin(&self, headers: &HeaderMap) -> bool {
        let mut hosts = headers.get_all(header::HOST).iter();
        hosts.next() == Some(&self.host)
            && hosts.next().is_none()
            && headers
                .get("x-forwarded-proto")
                .is_some_and(|scheme| scheme == "https")
    }
}

async fn fallback() -> Response {
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", "@zulip_django_realm_import_status")],
    )
        .into_response()
}

async fn status(
    State(state): State<Arc<ImportStatus>>,
    headers: HeaderMap,
    RoutePath(key): RoutePath<String>,
) -> Response {
    if !state.accepts_origin(&headers) {
        return fallback().await;
    }
    let language = Locales::for_request(&headers);
    let result = if super::user_reads::native_signup::valid_key(&key) {
        current_status(&state, &key, language)
            .await
            .unwrap_or(ResultStatus::Fallback)
    } else if matches!(key.len(), 24 | 40) {
        ResultStatus::Fallback
    } else {
        ResultStatus::Unauthenticated
    };
    let (status, body) = match result {
        ResultStatus::Success {
            status,
            redirect,
            localize,
        } => {
            let status = if localize {
                state.locales.gettext(language, &status)
            } else {
                &status
            };
            let mut body = json!({"result":"success","msg":"","status":status});
            if let Some(location) = redirect {
                body["redirect"] = location.into();
            }
            (StatusCode::OK, body)
        }
        ResultStatus::Unauthenticated => (
            StatusCode::BAD_REQUEST,
            json!({"result":"error","msg":state.locales.gettext(language, "Unauthenticated"),"code":"BAD_REQUEST"}),
        ),
        ResultStatus::Fallback => return fallback().await,
    };
    (
        status,
        [
            (header::CONTENT_LANGUAGE, language),
            (header::CACHE_CONTROL, "no-store"),
            (header::CONTENT_TYPE, "application/json"),
        ],
        body.to_string(),
    )
        .into_response()
}

async fn current_status(
    state: &ImportStatus,
    key: &str,
    language: &str,
) -> Result<ResultStatus, Box<dyn Error + Send + Sync>> {
    let mut connection = state.database.writer().await?;
    let tx = connection.transaction().await?;
    let Some(import) = tx.query_opt(CONFIRMATION, &[&key]).await? else {
        return Ok(ResultStatus::Unauthenticated);
    };
    let metadata = serde_json::from_str::<Value>(import.try_get("metadata")?)?;
    if !metadata.is_object()
        || [
            "is_import_work_queued",
            "need_select_realm_owner",
            "subdomain_unavailable",
        ]
        .into_iter()
        .any(|name| metadata.get(name).is_some_and(|value| !value.is_boolean()))
    {
        return Ok(ResultStatus::Fallback);
    }

    let realm: &str = import.try_get("string_id")?;
    let result = if metadata["is_import_work_queued"]
        .as_bool()
        .unwrap_or_default()
    {
        progress(&tx, state, realm).await?
    } else if let Some(created) = import.try_get::<_, Option<i32>>("created_realm_id")? {
        if metadata["need_select_realm_owner"]
            .as_bool()
            .unwrap_or_default()
        {
            ResultStatus::redirect(
                "No users matching provided email.",
                format!("/realm/import/post_process/{key}"),
            )
        } else {
            let email: &str = import.try_get("email")?;
            completed(&tx, state, created, email).await?
        }
    } else {
        let id: i64 = import.try_get("id")?;
        failed(&tx, state, id, &metadata, realm, key, language).await?
    };
    tx.commit().await?;
    Ok(result)
}

async fn progress(
    tx: &Transaction<'_>,
    state: &ImportStatus,
    realm: &str,
) -> Result<ResultStatus, Box<dyn Error + Send + Sync>> {
    let Some(row) = tx.query_opt(
        "SELECT id, deactivated, EXISTS (SELECT FROM zulip.zerver_message WHERE realm_id=realm.id) AS has_messages
         FROM zulip.zerver_realm realm WHERE string_id=$1",
        &[&realm],
    ).await? else {
        return Ok(ResultStatus::success(CONVERTING));
    };
    if !row.try_get::<_, bool>("deactivated")? {
        return Ok(ResultStatus::success("Finalizing import…"));
    }
    if row.try_get::<_, bool>("has_messages")? {
        return Ok(ResultStatus::success("Importing messages…"));
    }
    let Some(files) = state.local_uploads.clone() else {
        return Ok(ResultStatus::Fallback);
    };
    let realm_id: i32 = row.try_get("id")?;
    let has_files =
        tokio::task::spawn_blocking(move || files.has_regular_file(&format!("files/{realm_id}")))
            .await??;
    Ok(ResultStatus::success(if has_files {
        "Importing attachment data…"
    } else {
        "Importing converted Slack data…"
    }))
}

async fn failed(
    tx: &Transaction<'_>,
    state: &ImportStatus,
    id: i64,
    metadata: &Value,
    realm: &str,
    key: &str,
    language: &str,
) -> Result<ResultStatus, tokio_postgres::Error> {
    let registration = format!("/accounts/do_confirm/{key}");
    let unavailable = metadata["subdomain_unavailable"]
        .as_bool()
        .unwrap_or_default();
    if unavailable
        && tx
            .query_opt(
                "SELECT 1 FROM zulip.zerver_realm WHERE string_id=$1",
                &[&realm],
            )
            .await?
            .is_some()
    {
        return Ok(ResultStatus::redirect(
            "This organization URL is no longer available. Please choose a different URL.",
            registration,
        ));
    }
    let data_error = match metadata.get("invalid_user_emails") {
        Some(Value::Array(addresses)) if !addresses.is_empty() => {
            let Some(message) = invalid_addresses(state, language, addresses) else {
                return Ok(ResultStatus::Fallback);
            };
            Some(message)
        }
        None | Some(Value::Null | Value::Array(_)) => {
            match metadata.get("invalid_file_error_message") {
                Some(Value::String(message)) if !message.is_empty() => Some(message.clone()),
                None | Some(Value::String(_)) => None,
                Some(_) => return Ok(ResultStatus::Fallback),
            }
        }
        Some(_) => return Ok(ResultStatus::Fallback),
    };

    if let Some(message) = data_error {
        if unavailable {
            tx.execute("UPDATE zulip.zerver_preregistrationrealm SET data_import_metadata=data_import_metadata-'subdomain_unavailable' WHERE id=$1", &[&id]).await?;
        }
        return Ok(ResultStatus::stored(message, Some(registration)));
    }
    tx.execute(
        "UPDATE zulip.zerver_preregistrationrealm
        SET data_import_metadata=(CASE WHEN $2 THEN data_import_metadata-'subdomain_unavailable'
            ELSE data_import_metadata END) || '{\"unexpected_import_failure\":true}'::jsonb
        WHERE id=$1",
        &[&id, &unavailable],
    )
    .await?;
    Ok(ResultStatus::stored("unexpected_import_failure", None))
}

fn invalid_addresses(state: &ImportStatus, language: &str, addresses: &[Value]) -> Option<String> {
    let support = state.support_email.as_deref()?;
    let emails = addresses
        .iter()
        .map(Value::as_str)
        .collect::<Option<Vec<_>>>()?
        .join(", ");
    let translated = state.locales.ngettext(
        language,
        ADDRESS_ERROR,
        ADDRESSES_ERROR,
        addresses.len() as u64,
    );
    let count = addresses.len().to_string();
    Some(
        ADDRESS_ERROR_FIELDS
            .replace_all(translated, |parts: &Captures<'_>| match &parts[1] {
                "count" => count.as_str(),
                "support_email" => support,
                _ => emails.as_str(),
            })
            .into_owned(),
    )
}

async fn completed(
    tx: &Transaction<'_>,
    state: &ImportStatus,
    realm: i32,
    email: &str,
) -> Result<ResultStatus, tokio_postgres::Error> {
    let Some(origin) = state.organization_origins.get(&realm) else {
        return Ok(ResultStatus::Fallback);
    };
    let Some(account) = tx
        .query_opt(
            "SELECT u.id, u.email, u.password,
             coalesce(to_char(u.last_login AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI:SS'), '') AS last_login,
             (u.password NOT LIKE '!%' OR EXISTS (
            SELECT FROM zulip.zerver_realmauditlog WHERE modified_user_id=u.id AND event_type=122
         )) AS can_sign_in FROM zulip.zerver_userprofile u
         WHERE u.realm_id=$1 AND upper(u.delivery_email::text)=upper($2)
           AND u.is_active AND NOT u.is_bot AND NOT u.is_mirror_dummy",
            &[&realm, &email],
        )
        .await?
    else {
        return Ok(ResultStatus::Fallback);
    };
    Ok(if account.try_get::<_, bool>("can_sign_in")? {
        ResultStatus::redirect("Done!", format!("{origin}/login/"))
    } else {
        let link = state
            .password_reset_key
            .as_ref()
            .and_then(|key| password_reset_link::url(key, origin, &account));
        link.map_or(ResultStatus::Fallback, |location| {
            ResultStatus::redirect("Done!", location)
        })
    })
}
