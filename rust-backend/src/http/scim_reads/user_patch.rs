use std::{
    borrow::Cow,
    collections::{BTreeMap, HashSet},
    sync::Arc,
};

use axum::{
    body::to_bytes,
    extract::{Path, Request, State},
    http::{Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Deserializer, de::IgnoredAny};
use serde_json::Value;
use tokio_postgres::{Error, Row, Transaction};

use super::{
    Locales, Policy, Reads, Resource, USER_SCHEMA, USERS, fallback,
    group_write::lock_realm,
    missing_update_response,
    patch::{Operation, OrderedAttributes, parse_patch_operations},
    read_user, respond, scim_error, user_audiences, user_custom_write, user_email,
    user_notice::{Notification, ProfileNotice, localized_change},
    user_role, user_role_name,
};
use crate::draft_text::is_python_whitespace;
use crate::http::{
    password_api_key::standard_email,
    user_create_profile::AccountRole,
    user_deactivate,
    user_name_write::{supported_name, write_name},
    user_reactivate,
};

const MAX_BODY_BYTES: usize = 4096;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Put {
    schemas: [String; 1],
    id: Option<Value>,
    user_name: String,
    active: Option<bool>,
    role: Option<String>,
    #[serde(rename = "displayName")]
    _display_name: Option<IgnoredAny>,
    #[serde(rename = "meta")]
    _meta: Option<IgnoredAny>,
    #[serde(default, deserialize_with = "deserialize_name")]
    name: Option<PutName>,
    #[serde(flatten)]
    extra: OrderedAttributes,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct PutName {
    formatted: String,
    given_name: String,
    family_name: String,
}

impl PutName {
    pub(super) fn format(&self, name_formatted: bool) -> Cow<'_, str> {
        if name_formatted {
            Cow::Borrowed(&self.formatted)
        } else {
            let full = format!("{} {}", self.given_name, self.family_name);
            Cow::Owned(full.trim_matches(is_python_whitespace).to_owned())
        }
    }
}

fn deserialize_name<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<PutName>, D::Error> {
    PutName::deserialize(deserializer).map(Some)
}

impl Put {
    fn parse(
        body: &[u8],
        id: i32,
        custom_fields: Option<&BTreeMap<String, String>>,
        custom_order: Option<&[String]>,
    ) -> Option<Self> {
        let mut document: Self = serde_json::from_slice(body).ok()?;
        if document.schemas[0] != USER_SCHEMA
            || document.user_name.len() > 254
            || !standard_email(&document.user_name)
            || document.id.as_ref().is_some_and(|value| {
                value.as_i64() != Some(i64::from(id))
                    && value.as_str().is_none_or(|value| value != id.to_string())
            })
        {
            return None;
        }
        if !document.extra.0.is_empty() {
            let fields = custom_fields?;
            if !document.extra.0.iter().all(|(attribute, value)| {
                value.is_string() && fields.values().any(|attr| attr == attribute)
            }) {
                return None;
            }
            if document.extra.0.len() > 1 {
                let order = custom_order?;
                document
                    .extra
                    .0
                    .sort_by_key(|(attribute, _)| order.iter().position(|attr| attr == attribute));
            }
        }
        Some(document)
    }

    fn change(&self, name_formatted: bool) -> Option<Change> {
        let name = match &self.name {
            None => None,
            Some(name) => Some(Change::name(&name.format(name_formatted))?),
        };
        let custom = self
            .extra
            .0
            .iter()
            .map(|(attribute, value)| Some((attribute.clone(), value.as_str()?.to_owned())))
            .collect::<Option<Vec<_>>>()?;
        Some(Change {
            name,
            active: self.active,
            role: self.role.clone(),
            custom,
            ..Change::default()
        })
    }
}

#[derive(Default)]
struct Change {
    name: Option<String>,
    active: Option<bool>,
    email: Option<String>,
    role: Option<String>,
    custom: Vec<(String, String)>,
    patch_steps: Vec<Step>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    Name,
    Email,
    Role,
    SetActive,
    Custom(usize),
    CustomBatch,
}

impl Change {
    fn name(raw: &str) -> Option<String> {
        let name = supported_name(raw)?;
        (raw.is_empty() || !name.is_empty()).then(|| name.to_owned())
    }

    fn push_replace(
        &mut self,
        path: &str,
        value: &Value,
        custom_fields: Option<&BTreeMap<String, String>>,
    ) -> Option<()> {
        let step = match path {
            "name.formatted" if self.name.is_none() => {
                self.name = Some(Self::name(value.as_str()?)?);
                Step::Name
            }
            "active" if self.active.is_none() => {
                self.active = Some(value.as_bool()?);
                Step::SetActive
            }
            "userName" if self.email.is_none() => {
                let email = value.as_str()?;
                if !user_email::supported_address(email) {
                    return None;
                }
                self.email = Some(email.to_owned());
                Step::Email
            }
            "role" if self.role.is_none() => {
                self.role = Some(value.as_str()?.to_owned());
                Step::Role
            }
            _ if path != "name.formatted"
                && self.custom.len() < 3
                && self.custom.iter().all(|(attribute, _)| attribute != path)
                && custom_fields.is_some_and(|fields| fields.values().any(|attr| attr == path)) =>
            {
                let position = self.custom.len();
                self.custom
                    .push((path.to_owned(), value.as_str()?.to_owned()));
                Step::Custom(position)
            }
            _ => return None,
        };
        self.patch_steps.push(step);
        Some(())
    }

    fn parse_patch(body: &[u8], custom_fields: Option<&BTreeMap<String, String>>) -> Option<Self> {
        let operations: Vec<Operation> = parse_patch_operations(body)?;
        if !(1..=3).contains(&operations.len()) {
            return None;
        }
        let mut change = Self::default();
        for operation in operations {
            match operation {
                Operation::WithPath(operation) if operation.op.eq_ignore_ascii_case("replace") => {
                    change.push_replace(
                        &operation.path,
                        operation.value.as_ref()?,
                        custom_fields,
                    )?;
                }
                Operation::WithoutPath(operation)
                    if operation.op.eq_ignore_ascii_case("replace")
                        && !operation.value.0.is_empty() =>
                {
                    for (path, value) in operation.value.0 {
                        change.push_replace(&path, &value, custom_fields)?;
                    }
                }
                _ => return None,
            }
        }

        Some(change)
    }

    fn steps(&self) -> &[Step] {
        if self.patch_steps.is_empty() {
            if self.custom.is_empty() {
                &[Step::Name, Step::Email, Step::Role, Step::SetActive]
            } else {
                &[
                    Step::Name,
                    Step::Email,
                    Step::Role,
                    Step::SetActive,
                    Step::CustomBatch,
                ]
            }
        } else {
            &self.patch_steps
        }
    }
}

pub(super) async fn update(
    State(state): State<Arc<Reads>>,
    Path(raw_id): Path<String>,
    request: Request,
) -> Response {
    let Ok(id) = raw_id.parse::<i32>() else {
        return fallback();
    };
    let (parts, body) = request.into_parts();
    let path = format!("{USERS}/{id}");
    if id <= 0
        || parts.uri.path_and_query().map(|value| value.as_str()) != Some(path.as_str())
        || !parts
            .headers
            .get(header::CONTENT_TYPE)
            .is_some_and(|value| value == "application/scim+json" || value == "application/json")
    {
        return fallback();
    }
    let Some(activity) = &state.write_activity else {
        return fallback();
    };
    let Some(policy) = state.authorized_policy(&parts.headers).await else {
        return fallback();
    };
    let log_update = || {
        eprintln!(
            "SCIM {} user {id} scim-client:{:?}:realm:{}",
            parts.method, policy.client_name, policy.realm_id
        );
    };
    let Ok(body) = to_bytes(body, MAX_BODY_BYTES).await else {
        return fallback();
    };
    let custom_messages = state.users.profile_messages.as_ref().filter(|messages| {
        messages.custom_fields && policy.custom_profile_notification_bot.is_some()
    });
    let custom_fields = custom_messages.map(|_| &policy.custom_profile_fields);
    let (mut change, put_email) = if parts.method == Method::PUT {
        let Some(document) = Put::parse(
            &body,
            id,
            custom_fields,
            policy.custom_profile_field_order.as_deref(),
        ) else {
            return fallback();
        };
        let Some(change) = document.change(policy.name_formatted) else {
            return fallback();
        };
        (change, Some(document.user_name))
    } else {
        let Some(change) = Change::parse_patch(&body, custom_fields) else {
            return fallback();
        };
        (change, None)
    };
    let deactivation = state
        .users
        .deactivation
        .as_ref()
        .zip(policy.user_deactivation.as_ref());
    let name_cache = state.users.name_cache.as_ref();
    let email_writes = state.users.email.as_ref();
    let lifecycle_cache = match change.active {
        Some(true) if policy.user_reactivation => state.users.reactivation_cache.as_ref(),
        Some(false) => deactivation.map(|(config, _)| &config.cache),
        _ => None,
    };
    if (change.role.is_none()
        && change.custom.is_empty()
        && change.name.is_some()
        && name_cache.is_none())
        || (change.email.is_some() && email_writes.is_none())
        || (change.name.is_none()
            && change.email.is_none()
            && change.role.is_none()
            && change.custom.is_empty()
            && lifecycle_cache.is_none()
            && put_email.as_deref().zip(email_writes).is_none())
    {
        return fallback();
    }
    let unavailable = || StatusCode::SERVICE_UNAVAILABLE.into_response();
    let Ok(mut writer) = state.database.writer().await else {
        return unavailable();
    };
    let Ok(mut tx) = writer.transaction().await else {
        return unavailable();
    };
    let mut profile = match lock_profile(&tx, &policy, id).await {
        Ok(Some(profile)) => profile,
        Ok(None) => {
            if tx.rollback().await.is_err() {
                return unavailable();
            }
            return missing_update_response(
                &*writer,
                &policy,
                Resource::User,
                i64::from(id),
                &parts.headers,
            )
            .await;
        }
        Err(_) => return unavailable(),
    };
    let Ok(active) = profile.try_get::<_, bool>("is_active") else {
        return unavailable();
    };
    let language = Locales::for_request(&parts.headers);
    let mut invalidations = Vec::new();
    let mut events = Vec::<Notification<'_>>::new();
    if let Some(email) = put_email {
        let Ok(current) = profile.try_get::<_, &str>("delivery_email") else {
            return unavailable();
        };
        if email != current
            || (change.role.is_none()
                && change.name.is_none()
                && change.custom.is_empty()
                && lifecycle_cache.is_none())
        {
            if email_writes.is_none() || !user_email::supported_address(&email) {
                return rollback(tx).await;
            }
            change.email = Some(email);
        }
    }
    let next_active = change.active.filter(|next| *next != active);
    if next_active.is_some() && lifecycle_cache.is_none() {
        return rollback(tx).await;
    }
    let mut session_cleanup = None;
    for step in change.steps() {
        if !invalidations.is_empty()
            && matches!(
                step,
                Step::Name | Step::Role | Step::Custom(_) | Step::CustomBatch
            )
        {
            profile = match lock_profile(&tx, &policy, id).await {
                Ok(Some(profile)) => profile,
                Ok(None) => return rollback(tx).await,
                Err(_) => return unavailable(),
            };
        }
        match step {
            Step::Name => {
                let Some(name) = change.name.as_deref().filter(|name| !name.is_empty()) else {
                    continue;
                };
                let (Ok(old_name), Ok(active), Ok(unique_names)) = (
                    profile.try_get::<_, &str>("full_name"),
                    profile.try_get::<_, bool>("is_active"),
                    profile.try_get::<_, bool>("require_unique_names"),
                ) else {
                    return unavailable();
                };
                if name == old_name {
                    continue;
                }
                let Some(cache) = name_cache.filter(|_| !unique_names) else {
                    return rollback(tx).await;
                };
                let notice = if active {
                    let Some(messages) = state
                        .users
                        .profile_messages
                        .as_ref()
                        .filter(|messages| messages.names)
                    else {
                        return rollback(tx).await;
                    };
                    let Ok(profile_language) = profile.try_get("default_language") else {
                        return unavailable();
                    };
                    let Some(content) = localized_change(
                        &messages.locales,
                        profile_language,
                        "full name",
                        old_name,
                        name,
                    ) else {
                        return rollback(tx).await;
                    };
                    Some((content, &messages.settings))
                } else {
                    None
                };
                let (keys, recipients, event) =
                    match write_name(&tx, &profile, policy.realm_id, None, name).await {
                        Ok(update) => update,
                        Err(error) => {
                            eprintln!("Could not update SCIM name for user {id}: {error}");
                            return unavailable();
                        }
                    };
                invalidations.push((cache, keys));
                events.push(Notification::Event(recipients, event));
                if let Some((content, messages)) = notice {
                    let notice = match ProfileNotice::prepare(
                        &tx,
                        &policy,
                        messages,
                        policy.name_notification_bot.as_deref(),
                        id,
                        content,
                    )
                    .await
                    {
                        Ok(Some(notice)) => notice,
                        Ok(None) => return rollback(tx).await,
                        Err(_) => return unavailable(),
                    };
                    match notice.stage(tx, policy.realm_id, messages).await {
                        Ok(Some((transaction, event))) => {
                            tx = transaction;
                            events.push(event);
                        }
                        Ok(None) => return fallback(),
                        Err(error) => {
                            eprintln!("Could not stage SCIM name notice for user {id}: {error}");
                            return unavailable();
                        }
                    }
                }
            }
            Step::Email => {
                if let Some((email, writes)) = change.email.as_deref().zip(email_writes) {
                    match user_email::prepare(
                        &tx,
                        policy.realm_id,
                        id,
                        email,
                        writes,
                        policy.user_email_avatar.as_ref(),
                    )
                    .await
                    {
                        Ok(Some(user_email::EmailUpdate::Unchanged)) => (),
                        Ok(Some(user_email::EmailUpdate::Rejected(detail))) => {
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
                        Ok(Some(user_email::EmailUpdate::Conflict { active })) => {
                            if tx.rollback().await.is_err() {
                                return unavailable();
                            }
                            if Locales::for_request(&parts.headers) == "en" {
                                return user_email::conflict_response(
                                    email,
                                    active,
                                    &parts.headers,
                                );
                            }
                            return fallback();
                        }
                        Ok(Some(user_email::EmailUpdate::Changed {
                            keys,
                            events: email_events,
                        })) => {
                            invalidations.push((&writes.cache, keys));
                            events.extend(email_events.into_iter().map(Notification::from));
                        }
                        Ok(None) => return rollback(tx).await,
                        Err(_) => return unavailable(),
                    }
                }
            }
            Step::Role => {
                let Ok(current_role) = profile.try_get("role") else {
                    return unavailable();
                };
                let Some(role) = change
                    .role
                    .as_deref()
                    .filter(|role| user_role_name(current_role) != Some(*role))
                else {
                    continue;
                };
                let next = match role {
                    "owner" => AccountRole::Owner,
                    "administrator" => AccountRole::Administrator,
                    "moderator" => AccountRole::Moderator,
                    "member" => AccountRole::Member,
                    "guest" => AccountRole::Guest,
                    _ => return rollback(tx).await,
                };
                let Some(cache) = state
                    .users
                    .role_cache
                    .as_ref()
                    .filter(|_| policy.user_role_changes)
                else {
                    return rollback(tx).await;
                };
                let Ok(active) = profile.try_get::<_, bool>("is_active") else {
                    return unavailable();
                };
                let notice = if active {
                    let Some(messages) = state
                        .users
                        .profile_messages
                        .as_ref()
                        .filter(|messages| messages.roles)
                    else {
                        return rollback(tx).await;
                    };
                    match user_role::prepare_notice(
                        &tx, &policy, messages, &profile, next, language,
                    )
                    .await
                    {
                        Ok(Some(notice)) => Some((notice, &messages.settings)),
                        Ok(None) => return rollback(tx).await,
                        Err(_) => return unavailable(),
                    }
                } else {
                    None
                };
                let update =
                    match user_role::change_role(&tx, policy.realm_id, &profile, next).await {
                        Ok(Some(update)) => update,
                        Ok(None) => return rollback(tx).await,
                        Err(error) => {
                            eprintln!("SCIM role change failed for user {id}: {error}");
                            return unavailable();
                        }
                    };
                invalidations.push((cache, update.cache));
                let mut role_events = update.events.into_iter().map(Notification::from);
                let Some(role_event) = role_events.next() else {
                    return unavailable();
                };
                events.push(role_event);
                if let Some((notice, messages)) = notice {
                    match notice.stage(tx, policy.realm_id, messages).await {
                        Ok(Some((transaction, event))) => {
                            tx = transaction;
                            events.push(event);
                        }
                        Ok(None) => return fallback(),
                        Err(error) => {
                            eprintln!("Could not stage SCIM role notice for user {id}: {error}");
                            return unavailable();
                        }
                    }
                }
                events.extend(role_events);
            }
            Step::SetActive => {
                if let Some((next, cache)) = next_active.zip(lifecycle_cache) {
                    let update = if next {
                        user_reactivate::apply(&tx, policy.realm_id, None, id, cache)
                            .await
                            .map(|result| result.map(|update| (update.cache, update.events)))
                    } else {
                        user_deactivate::apply_scim(&tx, policy.realm_id, id, cache)
                            .await
                            .map(|result| result.map(|update| (update.cache, update.events)))
                    };
                    let (keys, lifecycle_events) = match update {
                        Ok(Some(update)) => update,
                        Ok(None) => return rollback(tx).await,
                        Err(_) => return unavailable(),
                    };
                    invalidations.push((cache, keys));
                    events.extend(lifecycle_events.into_iter().map(Notification::from));
                    if let Some((config, policy)) = deactivation.filter(|_| !next) {
                        let Ok(database) = state.database.independent_client().await else {
                            return unavailable();
                        };
                        session_cleanup =
                            Some((database, config, policy.session_cache_key_prefix.as_deref()));
                    }
                }
            }
            Step::Custom(_) | Step::CustomBatch => {
                let Some(messages) = custom_messages else {
                    return rollback(tx).await;
                };
                let fields = if let Step::Custom(index) = *step {
                    std::slice::from_ref(&change.custom[index])
                } else {
                    &change.custom
                };
                let mut updates = Vec::with_capacity(fields.len());
                for (attribute, value) in fields {
                    match user_custom_write::Replacement::prepare(
                        &tx, &policy, id, attribute, value,
                    )
                    .await
                    {
                        Ok(Some(update)) if update.changed() => updates.push(update),
                        Ok(Some(_)) => (),
                        Ok(None) => return rollback(tx).await,
                        Err(_) => return unavailable(),
                    }
                }
                if updates.is_empty() {
                    continue;
                }
                let Ok(public) = profile.try_get("public_profiles") else {
                    return unavailable();
                };
                let recipients =
                    match user_audiences::profile_audiences(&tx, policy.realm_id, id, public).await
                    {
                        Ok(Some((_, recipients))) => recipients,
                        Ok(None) => return rollback(tx).await,
                        Err(_) => return unavailable(),
                    };
                let Ok(active) = profile.try_get::<_, bool>("is_active") else {
                    return unavailable();
                };
                let notice = if active {
                    match user_custom_write::notice(&tx, &policy, messages, &profile, id, &updates)
                        .await
                    {
                        Ok(Some(notice)) => Some(notice),
                        Ok(None) => return rollback(tx).await,
                        Err(_) => return unavailable(),
                    }
                } else {
                    None
                };
                for update in updates {
                    match update.store(&tx, id).await {
                        Ok(Some(event)) => {
                            events.push(Notification::Event(recipients.clone(), event))
                        }
                        Ok(None) => return rollback(tx).await,
                        Err(error) => {
                            eprintln!(
                                "Could not update SCIM custom profile field for user {id}: {error}"
                            );
                            return unavailable();
                        }
                    }
                }
                if let Some(notice) = notice {
                    match notice.stage(tx, policy.realm_id, &messages.settings).await {
                        Ok(Some((transaction, event))) => {
                            tx = transaction;
                            events.push(event);
                        }
                        Ok(None) => return fallback(),
                        Err(error) => {
                            eprintln!(
                                "Could not stage SCIM custom profile notice for user {id}: {error}"
                            );
                            return unavailable();
                        }
                    }
                }
            }
        }
    }
    let location = format!("{}{path}", policy.origin);
    let response = match read_user(&tx, &policy, id, &location).await {
        Ok(Some(response)) => response,
        Ok(None) => return rollback(tx).await,
        Err(_) => return unavailable(),
    };
    if !invalidations.is_empty() || !events.is_empty() {
        let mut notifications = Vec::new();
        for event in events {
            let recipients = event.recipients();
            if recipients.is_empty() {
                continue;
            }
            let Some(queues) = activity
                .notification_queues(policy.realm_id, recipients)
                .await
            else {
                return unavailable();
            };
            notifications.push((queues, event));
        }
        for (cache, keys) in &invalidations {
            if cache.invalidate(keys).await.is_err() {
                return unavailable();
            }
        }
        for (_, notification) in &mut notifications {
            notification.warm().await;
        }
        if tx.commit().await.is_err() {
            return unavailable();
        }
        for (cache, keys) in &invalidations {
            if cache.invalidate(keys).await.is_err() {
                return unavailable();
            }
        }
        if let Some((database, config, prefix)) = session_cleanup
            && let Err(error) = user_deactivate::delete_sessions(
                &database,
                &config.sessions,
                &config.cache,
                &HashSet::from([id]),
                prefix,
            )
            .await
        {
            eprintln!("Could not clear sessions after SCIM deactivation for user {id}: {error}");
            return unavailable();
        }
        // Keep the writer guard until publication so local writes emit events in commit order.
        for (queues, event) in notifications {
            if let Err(error) = event.publish(activity, queues).await {
                eprintln!("Could not confirm SCIM update for user {id}: {error}");
                return unavailable();
            }
        }
    } else if tx.commit().await.is_err() {
        return unavailable();
    }
    log_update();
    respond(
        response,
        &parts.headers,
        Resource::User.vary(),
        Some(location),
    )
}

async fn rollback(tx: Transaction<'_>) -> Response {
    if tx.rollback().await.is_err() {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    fallback()
}

async fn lock_profile(
    tx: &Transaction<'_>,
    policy: &Policy,
    id: i32,
) -> Result<Option<Row>, Error> {
    if !lock_realm(tx, policy).await? {
        return Ok(None);
    }
    tx.query_opt(
        "SELECT u.id, u.full_name, u.email, u.delivery_email, u.api_key, u.is_bot, u.is_active, u.role,
                u.default_language, r.require_unique_names,
                EXISTS (SELECT 1 FROM zulip.zerver_namedusergroup p
                    WHERE p.usergroup_ptr_id=r.can_access_all_users_group_id
                      AND p.realm_id=r.id AND p.is_system_group
                      AND p.name='role:everyone') AS public_profiles
         FROM zulip.zerver_userprofile u JOIN zulip.zerver_realm r ON r.id = u.realm_id
         WHERE r.id = $1 AND u.id = $2 AND NOT u.is_bot
         FOR NO KEY UPDATE OF u",
        &[&policy.realm_id, &id],
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn parse_patch(body: &[u8]) -> Option<Change> {
        Change::parse_patch(body, None)
    }

    #[test]
    fn configured_custom_fields_accept_single_replace() {
        let fields = BTreeMap::from([("phone_number".to_owned(), "phoneNumber".to_owned())]);
        for operation in [
            json!({"op":"replace", "path":"phoneNumber", "value":"12345"}),
            json!({"op":"replace", "value":{"phoneNumber":"12345"}}),
        ] {
            let body = serde_json::to_vec(&json!({"Operations": [operation]})).unwrap();
            assert!(parse_patch(&body).is_none());
            let change = Change::parse_patch(&body, Some(&fields)).unwrap();
            assert!(matches!(change.steps(), [Step::Custom(0)]));
            assert_eq!(
                change.custom,
                vec![("phoneNumber".to_owned(), "12345".to_owned())]
            );
        }
        for operation in [
            json!({"op":"replace", "path":"phoneNumber", "value":12345}),
            json!({"op":"replace", "path":"phoneNumber.type", "value":"12345"}),
        ] {
            let body = serde_json::to_vec(&json!({"Operations": [operation]})).unwrap();
            assert!(Change::parse_patch(&body, Some(&fields)).is_none());
        }
    }

    #[test]
    fn put_accepts_one_configured_custom_field() {
        let fields = BTreeMap::from([("phone_number".to_owned(), "phoneNumber".to_owned())]);
        let document = |extra: &str| {
            format!(
                r#"{{"schemas":["{USER_SCHEMA}"],"userName":"user@example.com","name":{{"formatted":"Current Name"}}{extra}}}"#
            )
        };
        let body = document(r#","phoneNumber":"12345""#);
        assert!(Put::parse(body.as_bytes(), 19, None, None).is_none());
        let change = Put::parse(body.as_bytes(), 19, Some(&fields), None)
            .unwrap()
            .change(true)
            .unwrap();
        assert_eq!(
            change.custom,
            vec![("phoneNumber".to_owned(), "12345".to_owned())]
        );
        assert!(matches!(
            change.steps(),
            [
                Step::Name,
                Step::Email,
                Step::Role,
                Step::SetActive,
                Step::CustomBatch
            ]
        ));
        for invalid in [
            r#","phoneNumber":12345"#,
            r#","unknown":"12345""#,
            r#","phoneNumber":"12345","phoneNumber":"54321""#,
        ] {
            assert!(Put::parse(document(invalid).as_bytes(), 19, Some(&fields), None).is_none());
        }
    }

    #[test]
    fn custom_batch_uses_patch_order_and_put_policy_order() {
        let fields = BTreeMap::from([
            ("phone_number".to_owned(), "phoneNumber".to_owned()),
            ("birthday".to_owned(), "birthday".to_owned()),
        ]);
        let order = ["phoneNumber".to_owned(), "birthday".to_owned()];
        let put = format!(
            r#"{{"schemas":["{USER_SCHEMA}"],"userName":"user@example.com","birthday":"2000-01-01","phoneNumber":"12345"}}"#
        );
        assert!(Put::parse(put.as_bytes(), 19, Some(&fields), None).is_none());
        let change = Put::parse(put.as_bytes(), 19, Some(&fields), Some(&order))
            .unwrap()
            .change(true)
            .unwrap();
        assert_eq!(
            change
                .custom
                .iter()
                .map(|(attribute, _)| attribute)
                .collect::<Vec<_>>(),
            order.iter().collect::<Vec<_>>()
        );
        let patch = br#"{"Operations":[{"op":"replace","value":{"birthday":"2000-01-01","name.formatted":"Next Name","phoneNumber":"12345"}}]}"#;
        let change = Change::parse_patch(patch, Some(&fields)).unwrap();
        assert!(matches!(
            change.steps(),
            [Step::Custom(0), Step::Name, Step::Custom(1)]
        ));
        assert_eq!(change.custom[0].0, "birthday");
        assert_eq!(change.custom[1].0, "phoneNumber");
    }

    #[test]
    fn patch_preserves_name_and_activation_order() {
        let rename = json!({"op": "replace", "path": "name.formatted", "value": "New Name"});
        let reactivate = json!({"op": "replace", "path": "active", "value": true});
        let deactivate = json!({"op": "replace", "path": "active", "value": false});
        let encode = |operations: &[Value]| {
            serde_json::to_vec(&json!({
                "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
                "Operations": operations,
            }))
            .unwrap()
        };

        let body = encode(&[rename.clone(), reactivate.clone()]);
        assert!(matches!(
            parse_patch(&body),
            Some(Change { name: Some(name), active: Some(true), .. }) if name == "New Name"
        ));
        assert!(matches!(
            parse_patch(&encode(&[deactivate.clone(), rename.clone()])),
            Some(Change { name: Some(name), active: Some(false), .. }) if name == "New Name"
        ));
        assert!(matches!(
            parse_patch(&encode(std::slice::from_ref(&reactivate))),
            Some(Change {
                name: None,
                active: Some(true),
                ..
            })
        ));
        assert!(matches!(
            parse_patch(&encode(&[reactivate.clone(), rename.clone()]))
                .unwrap()
                .steps(),
            [Step::SetActive, Step::Name]
        ));
        assert!(matches!(
            parse_patch(&encode(&[rename.clone(), deactivate]))
                .unwrap()
                .steps(),
            [Step::Name, Step::SetActive]
        ));
        for operations in [
            vec![
                rename.clone(),
                json!({"op": "replace", "path": "department", "value": "Sales"}),
            ],
            vec![rename.clone(), reactivate, rename],
        ] {
            assert!(parse_patch(&encode(&operations)).is_none());
        }
    }

    #[test]
    fn pathless_patch_preserves_json_attribute_order() {
        let parse = |value| {
            parse_patch(
                format!(r#"{{"Operations":[{{"op":"replace","value":{value}}}]}}"#).as_bytes(),
            )
        };
        assert!(matches!(
            parse(r#"{"name.formatted":"New Name","active":true}"#),
            Some(Change { name: Some(name), active: Some(true), .. }) if name == "New Name"
        ));
        assert!(matches!(
            parse(r#"{"active":false,"name.formatted":"New Name"}"#),
            Some(Change { name: Some(name), active: Some(false), .. }) if name == "New Name"
        ));
        assert!(matches!(
            parse(r#"{"active":false}"#),
            Some(Change {
                name: None,
                active: Some(false),
                ..
            })
        ));
        assert!(matches!(
            parse(r#"{"name.formatted":"New Name"}"#),
            Some(Change { name: Some(name), active: None, .. }) if name == "New Name"
        ));
        assert!(matches!(
            parse(r#"{"active":true,"name.formatted":"New Name"}"#)
                .unwrap()
                .steps(),
            [Step::SetActive, Step::Name]
        ));
        assert!(matches!(
            parse(r#"{"name.formatted":"New Name","active":false}"#)
                .unwrap()
                .steps(),
            [Step::Name, Step::SetActive]
        ));
        for value in [
            r#"{"name.formatted":null,"active":true}"#,
            r#"{"active":true,"active":false}"#,
            r#"{"name.formatted":"New Name","active":true,"department":"Sales"}"#,
            r#"{"unknown":true}"#,
            r#"{}"#,
        ] {
            assert!(parse(value).is_none(), "{value}");
        }
    }

    #[test]
    fn patch_stages_standard_email_replacement_with_optional_rename() {
        let parse = |operations: &[Value]| {
            parse_patch(&serde_json::to_vec(&json!({"Operations": operations})).unwrap())
        };
        let direct = json!({"op":"replace","path":"userName","value":"New.User+sync@example.test"});
        let pathless = json!({"op":"replace","value":{"userName":"New.User+sync@example.test"}});
        for operation in [&direct, &pathless] {
            assert!(matches!(
                parse(std::slice::from_ref(operation)),
                Some(Change { email: Some(email), name: None, active: None, .. })
                    if email == "New.User+sync@example.test"
            ));
        }
        let rename = json!({"op":"replace","path":"name.formatted","value":"New Name"});
        for (operations, email_first) in [
            (vec![direct.clone(), rename.clone()], true),
            (vec![rename, direct.clone()], false),
        ] {
            let change = parse(&operations).unwrap();
            assert_eq!(change.name.as_deref(), Some("New Name"));
            assert!(change.email.is_some());
            assert_eq!(matches!(change.steps()[0], Step::Email), email_first);
        }
        let pathless = parse_patch(
            br#"{"Operations":[{"op":"replace","value":{"userName":"new@example.test","name.formatted":"New Name"}}]}"#,
        )
        .unwrap();
        assert!(matches!(pathless.steps(), [Step::Email, Step::Name]));
        let triple = parse(&[
            json!({"op":"replace","path":"active","value":false}),
            json!({"op":"replace","path":"userName","value":"new@example.test"}),
            json!({"op":"replace","path":"name.formatted","value":"New Name"}),
        ])
        .unwrap();
        assert!(matches!(
            triple.steps(),
            [Step::SetActive, Step::Email, Step::Name]
        ));
        for active in [false, true] {
            let activity = json!({"op":"replace","path":"active","value":active});
            for (operations, active_first) in [
                (vec![direct.clone(), activity.clone()], false),
                (vec![activity, direct.clone()], true),
            ] {
                let change = parse(&operations).unwrap();
                assert_eq!(change.active, Some(active));
                assert!(change.email.is_some());
                assert_eq!(matches!(change.steps()[0], Step::SetActive), active_first);
            }
        }
        let pathless = parse_patch(
            br#"{"Operations":[{"op":"replace","value":{"active":true,"userName":"new@example.test"}}]}"#,
        ).unwrap();
        assert!(matches!(pathless.steps(), [Step::SetActive, Step::Email]));
        for email in [
            "non ascii@éxample.test",
            "a..b@example.test",
            "a@localhost",
            "a@example.1",
        ] {
            assert!(parse(&[json!({"op":"replace","path":"userName","value":email})]).is_none());
        }
    }

    #[test]
    fn role_can_accompany_other_attributes_once() {
        let patch = br#"{"Operations":[{"op":"replace","value":{"role":"member","name.formatted":"Name"}}]}"#;
        let change = parse_patch(patch).unwrap();
        assert_eq!(change.role.as_deref(), Some("member"));
        assert!(matches!(change.steps(), [Step::Role, Step::Name]));
        let repeated = br#"{"Operations":[{"op":"replace","path":"role","value":"member"},{"op":"replace","path":"role","value":"member"}]}"#;
        assert!(parse_patch(repeated).is_none());
    }

    #[test]
    fn put_name_uses_the_configured_scim_name_fields() {
        let body = br#"{
            "schemas": ["urn:ietf:params:scim:schemas:core:2.0:User"],
            "userName": "test@example.test", "active": false,
            "role": "member", "displayName": "Display Name", "meta": {"resourceType": "User"},
            "name": {"formatted": "Display Name", "givenName": "First", "familyName": "Last"}
        }"#;
        let document = Put::parse(body, 19, None, None).unwrap();
        assert_eq!(
            document.change(true).unwrap().role.as_deref(),
            Some("member")
        );
        assert!(
            matches!(document.change(true), Some(Change { name: Some(name), active: Some(false), .. }) if name == "Display Name")
        );
        assert!(
            matches!(document.change(false), Some(Change { name: Some(name), active: Some(false), .. }) if name == "First Last")
        );
        let invalid = br#"{
            "schemas": ["urn:ietf:params:scim:schemas:core:2.0:User"],
            "userName": "test@example.test", "active": false, "name": null
        }"#;
        assert!(Put::parse(invalid, 19, None, None).is_none());
    }
}
