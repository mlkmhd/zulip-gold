use std::{collections::BTreeMap, sync::Arc};

use axum::{
    body::to_bytes,
    extract::{Request, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use tokio_postgres::{Error, Transaction};

use super::{
    Locales, Policy, ProfileMessages, Reads, Resource, USER_SCHEMA, USERS, UserCreation, fallback,
    group_write::lock_realm, json, patch::OrderedAttributes, read_user, respond, scim_error,
    user_audiences, user_custom_write, user_email, user_from_row, user_patch::PutName,
};
use crate::{
    draft_recipients::is_cross_realm_bot,
    http::{
        activity::ActivityPublisher,
        user_create::{self, StagedCreation},
        user_create_profile::{AccountRole, standard_full_name},
    },
};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NewUser {
    schemas: [String; 1],
    user_name: String,
    #[serde(default)]
    name: PutName,
    #[serde(default)]
    active: bool,
    #[serde(default)]
    role: String,
    #[serde(flatten)]
    extra: OrderedAttributes,
}

enum Creation {
    Valid {
        email: String,
        name: String,
        role: AccountRole,
        custom: Vec<(String, String)>,
    },
    Invalid(&'static str),
}

impl NewUser {
    fn parse(
        payload: &[u8],
        name_formatted: bool,
        custom_fields: Option<&BTreeMap<String, String>>,
        custom_order: Option<&[String]>,
    ) -> Option<Creation> {
        let mut body: Self = serde_json::from_slice(payload).ok()?;
        body.extra.order_custom(custom_fields, custom_order)?;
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
            custom: body.extra.custom_strings()?,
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
    let custom_messages = state.custom_profile_messages(&policy);
    let Some(creation) = NewUser::parse(
        &body,
        policy.name_formatted,
        custom_messages.map(|_| &policy.custom_profile_fields),
        policy.custom_profile_field_order.as_deref(),
    ) else {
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
    let (email, name, role, custom) = match creation {
        Creation::Valid {
            email,
            name,
            role,
            custom,
        } => (email, name, role, custom),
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
    let mut updates = Vec::with_capacity(custom.len());
    for (attribute, value) in &custom {
        match user_custom_write::Replacement::prepare(&tx, &policy, None, attribute, value).await {
            Ok(Some(update)) => updates.push(update),
            Ok(None) => return fallback(),
            Err(_) => return unavailable(),
        }
    }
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
            signup_id: None,
            signup_referrer: None,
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
    let created = if let Some(messages) = custom_messages.filter(|_| !updates.is_empty()) {
        create_with_custom(prepared, config, &policy, messages, updates, activity).await
    } else {
        async {
            let account = prepared
                .create(&config.policy, &config.messages, activity)
                .await?;
            let location = format!("{}{USERS}/{}", policy.origin, account.id);
            let user = user_from_row(&account.profile, &policy, account.id, location)?
                .ok_or("could not build new SCIM user response")?;
            Ok(Some((account.id, json(&user))))
        }
        .await
    };
    let (id, body) = match created {
        Ok(Some(response)) => response,
        Ok(None) => return fallback(),
        Err(error) => {
            eprintln!(
                "SCIM account creation failed for realm {}: {error}",
                policy.realm_id
            );
            return unavailable();
        }
    };
    let location = format!("{}{USERS}/{id}", policy.origin);
    eprintln!(
        "SCIM POST user {} scim-client:{:?}:realm:{}",
        id, policy.client_name, policy.realm_id
    );
    let mut response = respond(body, &parts.headers, Resource::User.vary(), Some(location));
    *response.status_mut() = StatusCode::CREATED;
    response
}

async fn create_with_custom(
    prepared: user_create::Prepared<'_>,
    config: &UserCreation,
    policy: &Policy,
    messages: &ProfileMessages,
    updates: Vec<user_custom_write::Replacement>,
    activity: &ActivityPublisher,
) -> Result<Option<(i32, Vec<u8>)>, Box<dyn std::error::Error + Send + Sync>> {
    let StagedCreation {
        account,
        transaction: tx,
        mut notices,
        public_profiles,
    } = prepared
        .prepare_creation(&config.policy, &config.messages)
        .await?
        .stage(&config.messages)
        .await?;
    let id = account.id;
    let realm = policy.realm_id;
    let Some((_, recipients)) =
        user_audiences::profile_audiences(&tx, realm, id, public_profiles).await?
    else {
        return Ok(None);
    };
    let profile = tx
        .query_one(
            "SELECT default_language FROM zulip.zerver_userprofile WHERE id = $1 AND realm_id = $2",
            &[&id, &realm],
        )
        .await?;
    let Some(notice) = user_custom_write::notice(
        &tx,
        policy,
        messages,
        profile.try_get("default_language")?,
        id,
        &updates,
    )
    .await?
    else {
        return Ok(None);
    };
    let mut events = Vec::with_capacity(updates.len());
    for update in updates {
        let Some(event) = update.store(&tx, id).await? else {
            return Ok(None);
        };
        events.push(event);
    }
    let Some((tx, mut notice)) = notice.stage(tx, realm, &messages.settings).await? else {
        return Ok(None);
    };
    let location = format!("{}{USERS}/{id}", policy.origin);
    let Some(response) = read_user(&tx, policy, id, &location).await? else {
        return Ok(None);
    };
    let account_queues = notices
        .queues(activity, realm)
        .await
        .ok_or("no account creation queues")?;
    let field_queues = activity
        .notification_queues(realm, &recipients)
        .await
        .ok_or("no custom field event queues")?;
    let notice_queues = activity
        .notification_queues(realm, notice.recipients())
        .await
        .ok_or("no custom profile notice queues")?;
    notices
        .warm(
            config
                .messages
                .send_cache
                .as_ref()
                .expect("account message cache"),
        )
        .await;
    notice.warm().await;
    tx.commit().await?;
    notices.publish(activity, account_queues).await?;
    for event in events {
        activity.notify_queues(field_queues.clone(), event).await?;
    }
    notice.publish(activity, notice_queues).await?;
    Ok(Some((id, response)))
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
            let result = NewUser::parse(payload(fields).as_bytes(), formatted, None, None);
            assert!(
                matches!(result, Some(Creation::Invalid(detail)) if detail.starts_with(expected_start))
            );
        }
        assert!(
            NewUser::parse(
                payload(r#","name":null,"active":true"#).as_bytes(),
                true,
                None,
                None
            )
            .is_none()
        );
        assert!(
            NewUser::parse(
                payload(r#","name":{"formatted":"Existing"},"active":null"#).as_bytes(),
                true,
                None,
                None,
            )
            .is_none()
        );
    }
    #[test]
    fn creation_orders_configured_custom_attributes() {
        let fields = BTreeMap::from([
            ("phone_number".to_owned(), "phoneNumber".to_owned()),
            ("birthday".to_owned(), "birthday".to_owned()),
        ]);
        let order = ["phoneNumber".to_owned(), "birthday".to_owned()];
        let payload = format!(
            r#"{{"schemas":["{USER_SCHEMA}"],"userName":"new@example.com","name":{{"formatted":"New User"}},"active":true,"birthday":"2000-01-01","phoneNumber":"12345"}}"#
        );
        assert!(NewUser::parse(payload.as_bytes(), true, None, None).is_none());
        let Some(Creation::Valid { custom, .. }) =
            NewUser::parse(payload.as_bytes(), true, Some(&fields), Some(&order))
        else {
            panic!("expected configured custom fields");
        };
        assert_eq!(
            custom,
            [
                ("phoneNumber".to_owned(), "12345".to_owned()),
                ("birthday".to_owned(), "2000-01-01".to_owned()),
            ]
        );
    }
}
