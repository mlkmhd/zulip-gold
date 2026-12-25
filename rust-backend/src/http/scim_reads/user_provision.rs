use std::sync::Arc;

use axum::{
    body::to_bytes,
    extract::{Request, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use tokio_postgres::{Error, Transaction};

use super::{
    Locales, Reads, Resource, USER_SCHEMA, USERS, fallback, group_write::lock_realm, json, respond,
    scim_error_response, user_from_row, user_patch::PutName,
};
use crate::{
    draft_recipients::is_cross_realm_bot,
    http::{
        password_api_key::standard_email, user_create, user_create_profile::standard_full_name,
    },
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct NewUser {
    schemas: [String; 1],
    user_name: String,
    name: PutName,
    active: bool,
    role: Option<String>,
}

impl NewUser {
    fn parse(payload: &[u8], name_formatted: bool) -> Option<(String, String)> {
        let body: Self = serde_json::from_slice(payload).ok()?;
        if body.schemas[0] != USER_SCHEMA
            || !body.active
            || body.role.as_deref().is_some_and(|role| role != "member")
            || body.user_name.len() > 254
            || !standard_email(&body.user_name)
        {
            return None;
        }
        let (local, domain) = body.user_name.split_once('@')?;
        let (_, suffix) = domain.rsplit_once('.')?;
        let name = body.name.format(name_formatted);
        if local.len() > 64
            || !local
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'))
            || suffix.len() < 2
            || !suffix.bytes().all(|byte| byte.is_ascii_alphabetic())
            || !standard_full_name(&name)
        {
            return None;
        }
        Some((body.user_name, name.into_owned()))
    }
}

async fn existing_account_active(
    tx: &Transaction<'_>,
    realm: i32,
    email: &str,
) -> Result<Option<bool>, Error> {
    let Some(row) = tx
        .query_opt(
            "SELECT u.delivery_email, u.is_active
             FROM zulip.zerver_userprofile u JOIN zulip.zerver_realm r ON r.id = u.realm_id
             WHERE r.id = $1 AND upper(u.delivery_email::text) = upper($2::text)
               AND NOT r.emails_restricted_to_domains AND NOT r.disallow_disposable_email_addresses",
            &[&realm, &email],
        )
        .await?
    else {
        return Ok(None);
    };
    let stored: &str = row.try_get(0)?;
    if stored.eq_ignore_ascii_case(email) {
        return Ok(Some(row.try_get(1)?));
    }
    Ok(None)
}

pub(super) async fn create(State(state): State<Arc<Reads>>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    if parts.uri.path_and_query().map(|value| value.as_str()) != Some(USERS)
        || !parts
            .headers
            .get(header::CONTENT_TYPE)
            .is_some_and(|value| value == "application/scim+json" || value == "application/json")
    {
        return fallback();
    }
    let Some(config) = &state.users.creation else {
        return fallback();
    };
    let Some(activity) = &state.write_activity else {
        return fallback();
    };
    let Some(policy) = state.authorized_policy(&parts.headers).await else {
        return fallback();
    };
    if !policy.user_creation
        || config.messages.realm_urls.get(&policy.realm_id) != Some(&policy.origin)
    {
        return fallback();
    }
    let Ok(body) = to_bytes(body, 4096).await else {
        return fallback();
    };
    let Some((email, name)) = NewUser::parse(&body, policy.name_formatted) else {
        return fallback();
    };
    let Some(bot_emails) = config.messages.cross_realm_bot_emails.as_deref() else {
        return fallback();
    };
    if is_cross_realm_bot(&email, bot_emails) {
        return fallback();
    }
    let unavailable = || StatusCode::SERVICE_UNAVAILABLE.into_response();
    let Ok(mut writer) = state.database.writer().await else {
        return unavailable();
    };
    let Ok(tx) = writer.transaction().await else {
        return unavailable();
    };
    match lock_realm(&tx, &policy).await {
        Ok(true) => (),
        Ok(false) => return fallback(),
        Err(_) => return unavailable(),
    }
    if Locales::for_request(&parts.headers) == "en" {
        match existing_account_active(&tx, policy.realm_id, &email).await {
            Ok(Some(active)) => {
                if tx.rollback().await.is_err() {
                    return unavailable();
                }
                let message = if active {
                    format!("{email} already has an account")
                } else {
                    "Account has been deactivated.".to_owned()
                };
                return scim_error_response(
                    StatusCode::CONFLICT,
                    format!("Email address already in use: ['{message}']"),
                    Some("uniqueness"),
                    &parts.headers,
                    Resource::User.vary(),
                );
            }
            Ok(None) => (),
            Err(_) => return unavailable(),
        }
    }
    let (local, domain) = email.split_once('@').expect("validated SCIM email address");
    let normalized_email = format!("{local}@{}", domain.to_ascii_lowercase());
    let prepared = match user_create::prepare_scim(
        tx,
        policy.realm_id,
        (&normalized_email, &name),
        &config.messages,
        &config.policy,
    )
    .await
    {
        Ok(Some(prepared)) => prepared,
        Ok(None) => return fallback(),
        Err(_) => return unavailable(),
    };
    let account = match prepared
        .create(&config.policy, &config.messages, activity)
        .await
    {
        Ok(account) => account,
        Err(error) => {
            eprintln!(
                "SCIM account creation failed for realm {}: {error}",
                policy.realm_id
            );
            return unavailable();
        }
    };
    let location = format!("{}{USERS}/{}", policy.origin, account.id);
    let Ok(Some(user)) = user_from_row(&account.profile, &policy, account.id, location.clone())
    else {
        return unavailable();
    };
    eprintln!(
        "SCIM POST user {} scim-client:{:?}:realm:{}",
        account.id, policy.client_name, policy.realm_id
    );
    let mut response = respond(
        json(&user),
        &parts.headers,
        Resource::User.vary(),
        Some(location),
    );
    *response.status_mut() = StatusCode::CREATED;
    response
}
