use std::{fmt::Write as _, sync::Arc};

use axum::{
    extract::{Path, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use tokio_postgres::Row;

use super::{ImportStatus, fallback};
use crate::{
    http::{
        browser_login::native_page_for_language, csrf, locale::Locales, session::cookie,
        user_reads::native_signup::valid_key,
    },
    markdown_code::escape_code,
};

pub(super) const ROUTE: &str = "/realm/import/post_process/{confirmation_key}";
const INSTRUCTIONS: &str = "No account in the imported data matched the email address you've verified with Zulip (<strong>%(verified_email)s</strong>). Select an account to associate your email address with.";
const VERIFIED_EMAIL: &str = "<strong>%(verified_email)s</strong>";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Settings {
    csrf_cookie_name: String,
    csrf_cookie_age: u32,
}

impl Settings {
    pub(super) fn valid(&self) -> bool {
        (1..=64).contains(&self.csrf_cookie_name.len())
            && self
                .csrf_cookie_name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
            && (1..=i32::MAX as u32).contains(&self.csrf_cookie_age)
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
            return (
                StatusCode::FOUND,
                [
                    (header::LOCATION, format!("{origin}/accounts/login/")),
                    (header::CACHE_CONTROL, "no-store".into()),
                ],
            )
                .into_response();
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
