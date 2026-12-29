use std::{fmt::Write as _, sync::Arc};

use axum::{
    body::to_bytes,
    extract::{Path, Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use tokio_postgres::Row;

use super::{ImportStatus, fallback};
use crate::{
    http::{
        browser_login::native_page_for_language,
        csrf::{self, WebPostScheme},
        form::Form,
        invitation_write::confirmation_key,
        locale::Locales,
        session::cookie,
        user_reads::native_signup::valid_key,
    },
    markdown_code::escape_code,
};

pub(super) const ROUTE: &str = "/realm/import/post_process/{confirmation_key}";
const INSTRUCTIONS: &str = "No account in the imported data matched the email address you've verified with Zulip (<strong>%(verified_email)s</strong>). Select an account to associate your email address with.";
const VERIFIED_EMAIL: &str = "<strong>%(verified_email)s</strong>";
const ACTIVATION_PATH: &str = "/accounts/do_confirm/";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Settings {
    csrf_cookie_name: String,
    csrf_cookie_age: u32,
    #[serde(default = "default_activation_validity_days")]
    activation_validity_days: i32,
}

fn default_activation_validity_days() -> i32 {
    1
}

impl Settings {
    pub(super) fn valid(&self) -> bool {
        (1..=64).contains(&self.csrf_cookie_name.len())
            && self
                .csrf_cookie_name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
            && (1..=i32::MAX as u32).contains(&self.csrf_cookie_age)
            && self.activation_validity_days >= 0
    }

    fn csrf(&self, headers: &HeaderMap) -> Option<(String, Option<HeaderValue>)> {
        if let Some(token) =
            cookie(headers, &self.csrf_cookie_name).and_then(csrf::form_token_for_cookie)
        {
            return Some((token, None));
        }
        let (secret, token) = csrf::new_cookie_and_form_token();
        let response = HeaderValue::from_str(&format!(
            "{}={secret}; Max-Age={}; Path=/; Secure; HttpOnly; SameSite=Lax",
            self.csrf_cookie_name, self.csrf_cookie_age,
        ))
        .ok()?;
        Some((token, Some(response)))
    }
}

pub(super) async fn get(
    State(state): State<Arc<ImportStatus>>,
    headers: HeaderMap,
    Path(key): Path<String>,
) -> Response {
    let Some(settings) = &state.owner_selection else {
        return fallback().await;
    };
    if !state.accepts_origin(&headers) || !valid_key(&key) {
        return fallback().await;
    }
    let OwnerOptions { email, accounts } = match load(&state, &key).await {
        Ok(Some(OwnerPage::Choose(options))) => options,
        Ok(Some(OwnerPage::Login(realm))) => {
            let Some(origin) = state.organization_origins.get(&realm) else {
                return fallback().await;
            };
            return redirect(format!("{origin}/accounts/login/"));
        }
        _ => return fallback().await,
    };
    let language = Locales::for_request(&headers);
    let Some(response) = render(
        &state.locales,
        language,
        settings,
        &headers,
        &key,
        &email,
        &accounts,
    ) else {
        return fallback().await;
    };
    response
}

fn redirect(location: String) -> Response {
    (
        StatusCode::FOUND,
        [
            (header::LOCATION, location),
            (header::CACHE_CONTROL, "no-store".into()),
        ],
    )
        .into_response()
}

pub(super) async fn post(
    State(state): State<Arc<ImportStatus>>,
    Path(key): Path<String>,
    request: Request,
) -> Response {
    let Some(settings) = &state.owner_selection else {
        return fallback().await;
    };
    let (parts, body) = request.into_parts();
    if !state.accepts_origin(&parts.headers) || !valid_key(&key) {
        return fallback().await;
    }
    let content_type = parts
        .headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .unwrap_or_default();
    if !content_type
        .trim()
        .eq_ignore_ascii_case("application/x-www-form-urlencoded")
    {
        return fallback().await;
    }
    let Ok(bytes) = to_bytes(body, 16 * 1024).await else {
        return fallback().await;
    };
    let Ok(form) = Form::from_urlencoded(None, &bytes) else {
        return fallback().await;
    };
    // The existing-account selection uses a different registration flow.
    if form.post_value("key") != Some(&key)
        || form.post_value("user_id") != Some("")
        || WebPostScheme::Https
            .validate(
                &parts.headers,
                cookie(&parts.headers, &settings.csrf_cookie_name),
                form.post_value("csrfmiddlewaretoken"),
            )
            .is_err()
    {
        return fallback().await;
    }

    match activate_new_owner(&state, &key, settings.activation_validity_days).await {
        Ok(Activation::Issued(location)) => redirect(location),
        Ok(Activation::Uncertain) => (
            StatusCode::SERVICE_UNAVAILABLE,
            [(header::CACHE_CONTROL, "no-store")],
        )
            .into_response(),
        _ => fallback().await,
    }
}

enum Activation {
    Issued(String),
    Delegate,
    Uncertain,
}

async fn activate_new_owner(
    state: &ImportStatus,
    key: &str,
    validity_days: i32,
) -> Result<Activation, Box<dyn std::error::Error + Send + Sync>> {
    let mut connection = state.database.writer().await?;
    let tx = connection.transaction().await?;
    let Some(import) = tx.query_opt(
        "SELECT registration.id, registration.email, realm.id AS realm_id, signup_type.id AS signup_type_id,
            registration.data_import_metadata->>'user_activation_url' AS activation_url
         FROM zulip.confirmation_confirmation AS confirmation
         JOIN zulip.django_content_type AS kind ON kind.id=confirmation.content_type_id
         JOIN zulip.zerver_preregistrationrealm AS registration ON registration.id=confirmation.object_id
         JOIN zulip.zerver_realm AS realm ON realm.id=registration.created_realm_id
            AND realm.string_id=registration.string_id AND NOT realm.deactivated
         JOIN zulip.django_content_type AS signup_type
             ON signup_type.app_label='zerver' AND signup_type.model='preregistrationuser'
         WHERE confirmation.confirmation_key=$1 AND confirmation.type=7
           AND kind.app_label='zerver' AND kind.model='preregistrationrealm'
           AND (confirmation.expiry_date IS NULL OR confirmation.expiry_date >= statement_timestamp())
           AND registration.status=0
           AND registration.data_import_metadata @> '{\"need_select_realm_owner\":true,\"import_from\":\"slack\"}'::jsonb
           AND NOT (registration.data_import_metadata @> '{\"is_import_work_queued\":true}'::jsonb)
           AND NOT EXISTS (SELECT FROM zulip.zerver_userprofile AS profile
               WHERE profile.realm_id=realm.id AND upper(profile.delivery_email)=upper(registration.email))
           AND NOT EXISTS (SELECT FROM zulip.zerver_preregistrationrealm AS other
               WHERE other.created_realm_id=realm.id AND other.id<>registration.id)
         FOR NO KEY UPDATE OF registration",
        &[&key],
    ).await? else {
        return Ok(Activation::Delegate);
    };

    let realm: i32 = import.try_get("realm_id")?;
    let Some(origin) = state.organization_origins.get(&realm) else {
        return Ok(Activation::Delegate);
    };
    let email: &str = import.try_get("email")?;
    let signup_type: i32 = import.try_get("signup_type_id")?;
    let activation_prefix = format!("{origin}{ACTIVATION_PATH}");
    if let Some(existing) = import.try_get::<_, Option<&str>>("activation_url")?
        && let Some(existing_key) = existing.strip_prefix(&activation_prefix).filter(|value| valid_key(value))
        && tx.query_opt(
            "SELECT 1 FROM zulip.confirmation_confirmation AS confirmation
             JOIN zulip.zerver_preregistrationuser AS signup ON signup.id=confirmation.object_id
               AND signup.realm_id=confirmation.realm_id
             WHERE confirmation.confirmation_key=$1 AND confirmation.realm_id=$2
               AND confirmation.type=1 AND confirmation.content_type_id=$3
               AND confirmation.expiry_date >= statement_timestamp()
               AND upper(signup.email::text)=upper($4) AND signup.status=0 AND signup.created_user_id IS NULL
               AND NOT signup.realm_creation AND signup.is_realm_importer AND signup.invited_as=100
               AND signup.password_required AND signup.external_auth_id IS NULL
               AND signup.include_realm_default_subscriptions",
            &[&existing_key, &realm, &signup_type, &email],
        ).await?.is_some()
    {
        return Ok(Activation::Issued(existing.to_owned()));
    }

    let signup: i64 = tx
        .query_one(
            "INSERT INTO zulip.zerver_preregistrationuser
            (email,full_name,full_name_validated,notify_referrer_on_join,invited_at,
             realm_creation,password_required,status,invited_as,include_realm_default_subscriptions,
             realm_id,is_realm_importer)
         VALUES ($1,'',false,false,transaction_timestamp(),false,true,0,100,true,$2,true)
         RETURNING id",
            &[&email, &realm],
        )
        .await?
        .try_get(0)?;
    let activation_key = confirmation_key();
    tx.execute(
        "INSERT INTO zulip.confirmation_confirmation
            (object_id,date_sent,confirmation_key,content_type_id,type,realm_id,expiry_date)
         VALUES ($1,transaction_timestamp(),$2,$3,1,$4,transaction_timestamp() + make_interval(days => $5))",
        &[&signup, &activation_key, &signup_type, &realm, &validity_days],
    ).await?;
    let registration: i64 = import.try_get("id")?;
    let activation_url = format!("{activation_prefix}{activation_key}");
    tx.execute(
        "UPDATE zulip.zerver_preregistrationrealm
         SET data_import_metadata=jsonb_set(data_import_metadata,'{user_activation_url}',to_jsonb($2::text))
         WHERE id=$1",
        &[&registration, &activation_url],
    ).await?;
    Ok(if tx.commit().await.is_ok() {
        Activation::Issued(activation_url)
    } else {
        Activation::Uncertain
    })
}

enum OwnerPage {
    Choose(OwnerOptions),
    Login(i32),
}

struct OwnerOptions {
    email: String,
    accounts: Vec<Row>,
}

async fn load(
    state: &ImportStatus,
    key: &str,
) -> Result<Option<OwnerPage>, Box<dyn std::error::Error + Send + Sync>> {
    let database = state.database.client().await?;
    // Use one statement so registration state and eligible accounts share a snapshot.
    let rows = database.query(
        "SELECT registration.email, profile.id, profile.full_name, profile.delivery_email,
            realm.id AS realm_id,
            registration.data_import_metadata @> '{\"need_select_realm_owner\":true}'::jsonb AS choose_owner
         FROM zulip.confirmation_confirmation AS confirmation
         JOIN zulip.django_content_type AS kind ON kind.id=confirmation.content_type_id
         JOIN zulip.zerver_preregistrationrealm AS registration ON registration.id=confirmation.object_id
         JOIN zulip.zerver_realm AS realm ON realm.id=registration.created_realm_id
            AND realm.string_id=registration.string_id AND NOT realm.deactivated
         LEFT JOIN zulip.zerver_userprofile AS profile ON profile.realm_id=realm.id
            AND registration.status=0
            AND registration.data_import_metadata @> '{\"need_select_realm_owner\":true}'::jsonb
            AND profile.is_active AND NOT profile.is_bot AND NOT profile.is_mirror_dummy AND NOT profile.is_deleted
         WHERE confirmation.confirmation_key=$1 AND confirmation.type=7
           AND kind.app_label='zerver' AND kind.model='preregistrationrealm'
           AND (confirmation.expiry_date IS NULL OR confirmation.expiry_date >= statement_timestamp())
           AND ((registration.status=0 AND registration.data_import_metadata @> '{\"need_select_realm_owner\":true}'::jsonb)
            OR (registration.status IN (0,1) AND registration.data_import_metadata @> '{\"need_select_realm_owner\":false}'::jsonb))
           AND NOT (registration.data_import_metadata @> '{\"is_import_work_queued\":true}'::jsonb)
         ORDER BY profile.full_name, profile.id",
        &[&key],
    ).await?;
    let Some(first) = rows.first() else {
        return Ok(None);
    };
    if first.try_get("choose_owner")? {
        Ok(Some(OwnerPage::Choose(OwnerOptions {
            email: first.try_get("email")?,
            accounts: rows,
        })))
    } else {
        Ok(Some(OwnerPage::Login(first.try_get("realm_id")?)))
    }
}

fn render(
    locales: &Locales,
    language: &'static str,
    settings: &Settings,
    headers: &HeaderMap,
    key: &str,
    email: &str,
    rows: &[Row],
) -> Option<Response> {
    let translate = |message| escape_code(locales.gettext(language, message));
    let localized = locales.gettext(language, INSTRUCTIONS);
    let (before, after) = localized.split_once(VERIFIED_EMAIL)?;
    let (token, cookie) = settings.csrf(headers)?;
    let mut content = format!(
        r#"<form method="post" action="/realm/import/post_process/{key}">
<input type="hidden" name="csrfmiddlewaretoken" value="{token}">
<input type="hidden" name="key" value="{key}">
<p>{}<strong>{}</strong>{}</p>
<label for="realm-import-owner">{}</label>
<select id="realm-import-owner" name="user_id">
<option value="" selected>{}</option>"#,
        escape_code(before),
        escape_code(email),
        escape_code(after),
        translate("Select your account"),
        translate("Create new account"),
    );
    for row in rows {
        if let Some(id) = row.try_get::<_, Option<i32>>("id").ok()? {
            let name: &str = row.try_get("full_name").ok()?;
            let delivery_email: &str = row.try_get("delivery_email").ok()?;
            write!(
                content,
                r#"<option value="{id}">{} ({})</option>"#,
                escape_code(name),
                escape_code(delivery_email)
            )
            .ok()?;
        }
    }
    write!(
        content,
        "</select><p><button type=\"submit\">{}</button></p></form>",
        translate("Confirm")
    )
    .ok()?;
    let mut response = native_page_for_language(
        StatusCode::OK,
        language,
        &translate("Finalize organization import"),
        &translate("Organization import completed!"),
        &content,
        cookie,
    );
    response
        .headers_mut()
        .insert(header::CONTENT_LANGUAGE, HeaderValue::from_static(language));
    response.headers_mut().insert(
        header::VARY,
        HeaderValue::from_static("Accept-Language, Cookie"),
    );
    Some(response)
}
