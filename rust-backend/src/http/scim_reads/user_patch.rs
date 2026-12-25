use std::{borrow::Cow, collections::HashSet, sync::Arc};

use axum::{
    body::to_bytes,
    extract::{Path, Request, State},
    http::{Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Deserializer};
use serde_json::Value;
use tokio_postgres::{Error, Row, Transaction};

use super::{
    Policy, Reads, Resource, USER_SCHEMA, USERS, fallback,
    group_write::lock_realm,
    patch::{Operation, parse_patch_operations},
    read_user, respond, user_email,
};
use crate::draft_text::is_python_whitespace;
use crate::http::{
    password_api_key::standard_email,
    user_deactivate,
    user_name_write::{supported_name, write_name},
    user_reactivate,
};

const MAX_BODY_BYTES: usize = 4096;

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Put {
    schemas: [String; 1],
    id: Option<Value>,
    user_name: String,
    active: Option<bool>,
    #[serde(default, deserialize_with = "deserialize_name")]
    name: Option<PutName>,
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
    fn parse(body: &[u8], id: i32) -> Option<Self> {
        let document: Self = serde_json::from_slice(body).ok()?;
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
        Some(document)
    }

    fn change(&self, name_formatted: bool) -> Option<Change> {
        let name = match &self.name {
            None => None,
            Some(name) => Some(Change::name(&name.format(name_formatted))?),
        };
        Some(Change {
            name,
            active: self.active,
            ..Change::default()
        })
    }
}

#[derive(Default)]
struct Change {
    name: Option<String>,
    active: Option<bool>,
    email: Option<String>,
    active_first: bool,
    email_before_name: bool,
}

enum Step {
    Name,
    Email,
    SetActive,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum UserPatchOperations {
    Single([Operation; 1]),
    Pair([Operation; 2]),
}

impl Change {
    fn name(raw: &str) -> Option<String> {
        let name = supported_name(raw)?;
        (raw.is_empty() || !name.is_empty()).then(|| name.to_owned())
    }

    fn replace(path: &str, value: &Value) -> Option<Self> {
        match path {
            "name.formatted" => Some(Self {
                name: Some(Self::name(value.as_str()?)?),
                ..Self::default()
            }),
            "active" => Some(Self {
                active: Some(value.as_bool()?),
                ..Self::default()
            }),
            "userName" => {
                let email = value.as_str()?;
                user_email::supported_address(email).then(|| Self {
                    email: Some(email.to_owned()),
                    ..Self::default()
                })
            }
            _ => None,
        }
    }

    fn parse(operation: &Operation) -> Option<Self> {
        match operation {
            Operation::WithPath(operation) if operation.op.eq_ignore_ascii_case("replace") => {
                Self::replace(&operation.path, operation.value.as_ref()?)
            }
            Operation::WithoutPath(operation) if operation.op.eq_ignore_ascii_case("replace") => {
                match operation.value.0.as_slice() {
                    [(path, value)] => Self::replace(path, value),
                    [(first_path, first), (second_path, second)] => Self::ordered_update(
                        Self::replace(first_path, first)?,
                        Self::replace(second_path, second)?,
                    ),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn ordered_update(first: Self, second: Self) -> Option<Self> {
        // Django saves each operation in order. A rename after activation
        // or before deactivation needs the active-account notification path.
        match (first, second) {
            (
                Self {
                    name: Some(name),
                    active: None,
                    email: None,
                    ..
                },
                Self {
                    name: None,
                    active: None,
                    email: Some(email),
                    ..
                },
            ) => Some(Self {
                name: Some(name),
                email: Some(email),
                ..Self::default()
            }),
            (
                Self {
                    name: None,
                    active: None,
                    email: Some(email),
                    ..
                },
                Self {
                    name: Some(name),
                    active: None,
                    email: None,
                    ..
                },
            ) => Some(Self {
                name: Some(name),
                email: Some(email),
                email_before_name: true,
                ..Self::default()
            }),
            (
                Self {
                    name: Some(name),
                    active: None,
                    email: None,
                    ..
                },
                Self {
                    name: None,
                    active: Some(true),
                    email: None,
                    ..
                },
            ) => Some(Self {
                name: Some(name),
                active: Some(true),
                ..Self::default()
            }),
            (
                Self {
                    name: None,
                    active: Some(false),
                    email: None,
                    ..
                },
                Self {
                    name: Some(name),
                    active: None,
                    email: None,
                    ..
                },
            ) => Some(Self {
                name: Some(name),
                active: Some(false),
                active_first: true,
                ..Self::default()
            }),
            (
                Self {
                    email: Some(email),
                    name: None,
                    active: None,
                    ..
                },
                Self {
                    active: Some(active),
                    name: None,
                    email: None,
                    ..
                },
            ) => Some(Self {
                email: Some(email),
                active: Some(active),
                ..Self::default()
            }),
            (
                Self {
                    active: Some(active),
                    name: None,
                    email: None,
                    ..
                },
                Self {
                    email: Some(email),
                    name: None,
                    active: None,
                    ..
                },
            ) => Some(Self {
                email: Some(email),
                active: Some(active),
                active_first: true,
                ..Self::default()
            }),
            _ => None,
        }
    }

    fn parse_patch(body: &[u8]) -> Option<Self> {
        match parse_patch_operations(body)? {
            UserPatchOperations::Single([operation]) => Self::parse(&operation),
            UserPatchOperations::Pair([first, second]) => {
                Self::ordered_update(Self::parse(&first)?, Self::parse(&second)?)
            }
        }
    }

    fn steps(&self) -> [Step; 3] {
        if self.active_first {
            [Step::SetActive, Step::Name, Step::Email]
        } else if self.email_before_name {
            [Step::Email, Step::Name, Step::SetActive]
        } else {
            [Step::Name, Step::Email, Step::SetActive]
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
    let Ok(body) = to_bytes(body, MAX_BODY_BYTES).await else {
        return fallback();
    };
    let (mut change, put_email) = if parts.method == Method::PUT {
        let Some(document) = Put::parse(&body, id) else {
            return fallback();
        };
        let Some(change) = document.change(policy.name_formatted) else {
            return fallback();
        };
        (change, Some(document.user_name))
    } else {
        let Some(change) = Change::parse_patch(&body) else {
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
    if (change.name.is_some() && name_cache.is_none())
        || (change.email.is_some() && email_writes.is_none())
        || (change.name.is_none()
            && change.email.is_none()
            && lifecycle_cache.is_none()
            && put_email.as_deref().zip(email_writes).is_none())
    {
        return fallback();
    }
    let unavailable = || StatusCode::SERVICE_UNAVAILABLE.into_response();
    let Ok(mut writer) = state.database.writer().await else {
        return unavailable();
    };
    let Ok(tx) = writer.transaction().await else {
        return unavailable();
    };
    let mut profile = match lock_profile(&tx, &policy, id).await {
        Ok(Some(profile)) => profile,
        Ok(None) => return rollback(tx).await,
        Err(_) => return unavailable(),
    };
    if let Some(email) = put_email {
        let Ok(current) = profile.try_get::<_, &str>("delivery_email") else {
            return unavailable();
        };
        if email != current || (change.name.is_none() && lifecycle_cache.is_none()) {
            if email_writes.is_none() || !user_email::supported_address(&email) {
                return rollback(tx).await;
            }
            change.email = Some(email);
        }
    }
    let Ok(active) = profile.try_get::<_, bool>("is_active") else {
        return unavailable();
    };
    let next_active = change.active.filter(|next| *next != active);
    if next_active.is_some() && lifecycle_cache.is_none() {
        return rollback(tx).await;
    }
    let mut invalidations = Vec::new();
    let mut events = Vec::new();
    let mut session_cleanup = None;
    for step in change.steps() {
        match step {
            Step::Name => {
                if let Some((name, cache)) = change.name.as_deref().zip(name_cache) {
                    let Ok(unique_names) = profile.try_get::<_, bool>("require_unique_names")
                    else {
                        return unavailable();
                    };
                    if unique_names {
                        return rollback(tx).await;
                    }
                    if change.email_before_name || change.active_first && next_active.is_some() {
                        profile = match lock_profile(&tx, &policy, id).await {
                            Ok(Some(profile)) => profile,
                            Ok(None) => return rollback(tx).await,
                            Err(_) => return unavailable(),
                        };
                    }
                    let Ok(old_name) = profile.try_get::<_, &str>("full_name") else {
                        return unavailable();
                    };
                    if !name.is_empty() && name != old_name {
                        let Ok(active) = profile.try_get::<_, bool>("is_active") else {
                            return unavailable();
                        };
                        // Changing an active user's name also sends a private message.
                        if active {
                            return rollback(tx).await;
                        }
                        let Ok((keys, recipients, event)) =
                            write_name(&tx, &profile, policy.realm_id, None, name).await
                        else {
                            return unavailable();
                        };
                        invalidations.push((cache, keys));
                        events.push((recipients, event));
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
                        Ok(Some(user_email::EmailUpdate::Changed {
                            keys,
                            events: email_events,
                        })) => {
                            invalidations.push((&writes.cache, keys));
                            events.extend(email_events);
                        }
                        Ok(None) => return rollback(tx).await,
                        Err(_) => return unavailable(),
                    }
                }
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
                    events.extend(lifecycle_events);
                    if let Some((config, policy)) = deactivation.filter(|_| !next) {
                        let Ok(database) = state.database.independent_client().await else {
                            return unavailable();
                        };
                        session_cleanup =
                            Some((database, config, policy.session_cache_key_prefix.as_deref()));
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
    if !invalidations.is_empty() {
        let mut notifications = Vec::new();
        for (recipients, event) in events {
            if recipients.is_empty() {
                continue;
            }
            let Some(queues) = activity
                .notification_queues(policy.realm_id, &recipients)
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
            if let Err(error) = activity.notify_queues(queues, event).await {
                eprintln!("Could not confirm SCIM update for user {id}: {error}");
                return unavailable();
            }
        }
    } else if tx.commit().await.is_err() {
        return unavailable();
    }
    eprintln!(
        "SCIM {} user {id} scim-client:{:?}:realm:{}",
        parts.method, policy.client_name, policy.realm_id
    );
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
        "SELECT u.id, u.full_name, u.email, u.delivery_email, u.api_key, u.is_bot, u.is_active,
                r.require_unique_names,
                EXISTS(SELECT 1 FROM zulip.zerver_namedusergroup permission
                       WHERE permission.usergroup_ptr_id = r.can_access_all_users_group_id
                         AND permission.realm_id = r.id AND permission.is_system_group
                         AND permission.name = 'role:everyone') AS public_profiles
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

    #[test]
    fn patch_can_rename_before_reactivating_or_after_deactivating() {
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
            Change::parse_patch(&body),
            Some(Change { name: Some(name), active: Some(true), active_first: false, .. }) if name == "New Name"
        ));
        assert!(matches!(
            Change::parse_patch(&encode(&[deactivate, rename.clone()])),
            Some(Change { name: Some(name), active: Some(false), active_first: true, .. }) if name == "New Name"
        ));
        assert!(matches!(
            Change::parse_patch(&encode(std::slice::from_ref(&reactivate))),
            Some(Change {
                name: None,
                active: Some(true),
                ..
            })
        ));
        for operations in [
            vec![reactivate.clone(), rename.clone()],
            vec![
                rename.clone(),
                json!({"op": "replace", "path": "active", "value": false}),
            ],
            vec![
                rename.clone(),
                json!({"op": "replace", "path": "role", "value": "member"}),
            ],
            vec![rename.clone(), reactivate, rename],
        ] {
            assert!(Change::parse_patch(&encode(&operations)).is_none());
        }
    }

    #[test]
    fn pathless_patch_preserves_json_attribute_order() {
        let parse = |value| {
            Change::parse_patch(
                format!(r#"{{"Operations":[{{"op":"replace","value":{value}}}]}}"#).as_bytes(),
            )
        };
        assert!(matches!(
            parse(r#"{"name.formatted":"New Name","active":true}"#),
            Some(Change { name: Some(name), active: Some(true), active_first: false, .. }) if name == "New Name"
        ));
        assert!(matches!(
            parse(r#"{"active":false,"name.formatted":"New Name"}"#),
            Some(Change { name: Some(name), active: Some(false), active_first: true, .. }) if name == "New Name"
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
        for value in [
            r#"{"active":true,"name.formatted":"New Name"}"#,
            r#"{"name.formatted":"New Name","active":false}"#,
            r#"{"name.formatted":null,"active":true}"#,
            r#"{"active":true,"active":false}"#,
            r#"{"name.formatted":"New Name","active":true,"role":"member"}"#,
            r#"{"unknown":true}"#,
            r#"{}"#,
        ] {
            assert!(parse(value).is_none(), "{value}");
        }
    }

    #[test]
    fn patch_stages_standard_email_replacement_with_optional_rename() {
        let parse = |operations: &[Value]| {
            Change::parse_patch(&serde_json::to_vec(&json!({"Operations": operations})).unwrap())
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
        let pathless = Change::parse_patch(
            br#"{"Operations":[{"op":"replace","value":{"userName":"new@example.test","name.formatted":"New Name"}}]}"#,
        )
        .unwrap();
        assert!(matches!(
            pathless.steps(),
            [Step::Email, Step::Name, Step::SetActive]
        ));
        assert!(parse(&[
            json!({"op":"replace","value":{"userName":"new@example.test","name.formatted":"New Name"}}),
            json!({"op":"replace","path":"active","value":true}),
        ])
        .is_none());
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
        let pathless = Change::parse_patch(
            br#"{"Operations":[{"op":"replace","value":{"active":true,"userName":"new@example.test"}}]}"#,
        ).unwrap();
        assert!(matches!(
            pathless.steps(),
            [Step::SetActive, Step::Name, Step::Email]
        ));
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
    fn put_name_uses_the_configured_scim_name_fields() {
        let body = br#"{
            "schemas": ["urn:ietf:params:scim:schemas:core:2.0:User"],
            "userName": "test@example.test", "active": false,
            "name": {"formatted": "Display Name", "givenName": "First", "familyName": "Last"}
        }"#;
        let document = Put::parse(body, 19).unwrap();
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
        assert!(Put::parse(invalid, 19).is_none());
    }
}
