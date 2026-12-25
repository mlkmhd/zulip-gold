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
    scim_error, user_email, user_from_row, user_patch::PutName,
};
use crate::{
    draft_recipients::is_cross_realm_bot,
    http::{
        user_create,
        user_create_profile::{AccountRole, standard_full_name},
    },
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct NewUser {
    schemas: [String; 1],
    user_name: String,
    #[serde(default)]
    name: PutName,
    #[serde(default)]
    active: bool,
    #[serde(default)]
    role: String,
}

enum Creation {
    Valid {
        email: String,
        name: String,
        role: AccountRole,
    },
    Invalid(&'static str),
}

impl NewUser {
    fn parse(payload: &[u8], name_formatted: bool) -> Option<Creation> {
        let body: Self = serde_json::from_slice(payload).ok()?;
        let (local, _) = body.user_name.split_once('@')?;
        if body.schemas[0] != USER_SCHEMA
            || local.len() > 64
            || !user_email::supported_address(&body.user_name)
        {
            return None;
        }
        let name = body.name.format(name_formatted);
        if name.is_empty() {
            return Some(Creation::Invalid(
                "Must specify name.formatted, name.givenName or name.familyName when creating a new user",
            ));
        }
        if !standard_full_name(&name) {
            return None;
        }
        if !body.active {
            return Some(Creation::Invalid("New user must have active=True"));
        }
        let role = match body.role.as_str() {
            "owner" => AccountRole::Owner,
            "administrator" => AccountRole::Administrator,
            "moderator" => AccountRole::Moderator,
            "" | "member" => AccountRole::Member,
            "guest" => AccountRole::Guest,
            _ => return None,
        };
        Some(Creation::Valid {
            email: body.user_name,
            name: name.into_owned(),
            role,
        })
    }
}

enum AddressCheck {
    Allowed {
        restricted: bool,
        disallows_disposable: bool,
    },
    Declined,
    Rejected(&'static str),
    Conflict {
        active: bool,
    },
}

async fn check_address(
    tx: &Transaction<'_>,
    realm: i32,
    email: &str,
    disposable_domains: Option<&user_email::DisposableDomains>,
) -> Result<AddressCheck, Error> {
    let Some(row) = tx
        .query_opt(
            "SELECT r.emails_restricted_to_domains, r.disallow_disposable_email_addresses,
                    u.delivery_email, u.is_active
             FROM zulip.zerver_realm r LEFT JOIN zulip.zerver_userprofile u
               ON u.realm_id = r.id AND upper(u.delivery_email::text) = upper($2::text)
             WHERE r.id = $1",
            &[&realm, &email],
        )
        .await?
    else {
        return Ok(AddressCheck::Declined);
    };
    let restricted = row.try_get("emails_restricted_to_domains")?;
    let disallows_disposable = row.try_get("disallow_disposable_email_addresses")?;
    match user_email::check_domain(
        tx,
        realm,
        email,
        (restricted, disallows_disposable),
        disposable_domains,
    )
    .await?
    {
        user_email::DomainCheck::Allowed => (),
        user_email::DomainCheck::Declined => return Ok(AddressCheck::Declined),
        user_email::DomainCheck::Rejected(detail) => return Ok(AddressCheck::Rejected(detail)),
    }
    if let Some(existing) = row.try_get::<_, Option<&str>>("delivery_email")? {
        if existing.eq_ignore_ascii_case(email) {
            return Ok(AddressCheck::Conflict {
                active: row.try_get("is_active")?,
            });
        }
        return Ok(AddressCheck::Declined);
    }
    Ok(AddressCheck::Allowed {
        restricted,
        disallows_disposable,
    })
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
    let Some(creation) = NewUser::parse(&body, policy.name_formatted) else {
        return fallback();
    };
    let Some(bot_emails) = config.messages.cross_realm_bot_emails.as_deref() else {
        return fallback();
    };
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
    let (email, name, role) = match creation {
        Creation::Valid { email, name, role } => (email, name, role),
        Creation::Invalid(detail) => {
            if tx.rollback().await.is_err() {
                return unavailable();
            }
            return scim_error(
                StatusCode::BAD_REQUEST,
                detail.to_owned(),
                &parts.headers,
                Resource::User.vary(),
            );
        }
    };
    if is_cross_realm_bot(&email, bot_emails) {
        return fallback();
    }
    let restrictions = match check_address(
        &tx,
        policy.realm_id,
        &email,
        config.disposable_domains.as_ref(),
    )
    .await
    {
        Ok(AddressCheck::Allowed {
            restricted,
            disallows_disposable,
        }) => (restricted, disallows_disposable),
        Ok(AddressCheck::Declined) => return fallback(),
        Ok(AddressCheck::Conflict { active }) if Locales::for_request(&parts.headers) == "en" => {
            if tx.rollback().await.is_err() {
                return unavailable();
            }
            return user_email::conflict_response(&email, active, &parts.headers);
        }
        Ok(AddressCheck::Conflict { .. }) => return fallback(),
        Ok(AddressCheck::Rejected(detail)) => {
            if tx.rollback().await.is_err() {
                return unavailable();
            }
            return scim_error(
                StatusCode::BAD_REQUEST,
                detail.to_owned(),
                &parts.headers,
                Resource::User.vary(),
            );
        }
        Err(_) => return unavailable(),
    };
    let (local, domain) = email.split_once('@').expect("validated SCIM email address");
    let normalized_email = format!("{local}@{}", domain.to_ascii_lowercase());
    let restricted_profile = policy
        .restricted_user_profile
        .as_ref()
        .filter(|_| Locales::for_request(&parts.headers) == "en");
    let prepared = match user_create::prepare_scim(
        tx,
        policy.realm_id,
        (&normalized_email, &name),
        restrictions,
        user_create::AccountOptions {
            role,
            restricted_profile,
            skip_default_channels: role == AccountRole::Guest
                && policy.create_guests_without_streams,
        },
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_required_creation_fields_in_django_order() {
        let payload = |fields: &str| {
            format!(r#"{{"schemas":["{USER_SCHEMA}"],"userName":"existing@example.com"{fields}}}"#)
        };
        for (fields, formatted, expected_start) in [
            ("", true, "Must specify name.formatted"),
            (
                r#","name":{},"active":false"#,
                false,
                "Must specify name.formatted",
            ),
            (
                r#","name":{"formatted":"Ignored","givenName":" "},"active":true"#,
                false,
                "Must specify name.formatted",
            ),
            (r#","name":{"formatted":"Existing"}"#, true, "New user must"),
            (
                r#","name":{"formatted":"Existing"},"active":false"#,
                true,
                "New user must",
            ),
        ] {
            let result = NewUser::parse(payload(fields).as_bytes(), formatted);
            assert!(
                matches!(result, Some(Creation::Invalid(detail)) if detail.starts_with(expected_start))
            );
        }
        assert!(
            NewUser::parse(payload(r#","name":null,"active":true"#).as_bytes(), true).is_none()
        );
        assert!(
            NewUser::parse(
                payload(r#","name":{"formatted":"Existing"},"active":null"#).as_bytes(),
                true,
            )
            .is_none()
        );
    }
}
