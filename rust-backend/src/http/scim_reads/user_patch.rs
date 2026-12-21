use std::{collections::HashSet, sync::Arc};

use axum::{
    body::to_bytes,
    extract::{Path, Request, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use tokio_postgres::{Error, Row, Transaction};

use super::{
    Policy, Reads, Resource, USERS, fallback,
    group_write::{PatchOperation, lock_realm},
    read_user, respond,
};
use crate::http::{
    user_deactivate,
    user_name_write::{supported_name, write_name},
    user_reactivate,
};

const MAX_BODY_BYTES: usize = 4096;

enum Change<'a> {
    Name(&'a str),
    Active(bool),
}

impl<'a> Change<'a> {
    fn parse(operation: &'a PatchOperation) -> Option<Self> {
        if !operation.op.eq_ignore_ascii_case("replace") {
            return None;
        }
        let value = operation.value.as_ref()?;
        match operation.path.as_str() {
            "name.formatted" => {
                let raw_name = value.as_str()?;
                let name = supported_name(raw_name)?;
                (raw_name.is_empty() || !name.is_empty()).then_some(Self::Name(name))
            }
            "active" => Some(Self::Active(value.as_bool()?)),
            _ => None,
        }
    }
}

pub(super) async fn patch(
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
    let Some(operation) = PatchOperation::parse(&body) else {
        return fallback();
    };
    let Some(change) = Change::parse(&operation) else {
        return fallback();
    };
    let deactivation = state
        .users
        .deactivation
        .as_ref()
        .zip(policy.user_deactivation.as_ref());
    let cache = match &change {
        Change::Name(_) => state.users.name_cache.as_ref(),
        Change::Active(true) if policy.user_reactivation => state.users.reactivation_cache.as_ref(),
        Change::Active(false) => deactivation.map(|(config, _)| &config.cache),
        Change::Active(true) => None,
    };
    let Some(cache) = cache else {
        return fallback();
    };
    let unavailable = || StatusCode::SERVICE_UNAVAILABLE.into_response();
    let Ok(mut writer) = state.database.writer().await else {
        return unavailable();
    };
    let Ok(tx) = writer.transaction().await else {
        return unavailable();
    };
    let profile = match lock_profile(&tx, &policy, id).await {
        Ok(Some(profile)) => profile,
        Ok(None) => return rollback(tx).await,
        Err(_) => return unavailable(),
    };
    let Ok(active) = profile.try_get::<_, bool>("is_active") else {
        return unavailable();
    };
    let deactivating = active && matches!(change, Change::Active(false));
    let update = match change {
        Change::Name(name) => {
            let Ok(unique_names) = profile.try_get::<_, bool>("require_unique_names") else {
                return unavailable();
            };
            if unique_names {
                return rollback(tx).await;
            }
            let Ok(old_name) = profile.try_get::<_, &str>("full_name") else {
                return unavailable();
            };
            if name.is_empty() || name == old_name {
                None
            } else {
                // Changing an active user's name also sends a private message.
                if active {
                    return rollback(tx).await;
                }
                let Ok((keys, recipients, event)) =
                    write_name(&tx, &profile, policy.realm_id, None, name).await
                else {
                    return unavailable();
                };
                Some((keys, vec![(recipients, event)]))
            }
        }
        Change::Active(next) if next == active => None,
        Change::Active(true) => {
            match user_reactivate::apply(&tx, policy.realm_id, None, id, cache).await {
                Ok(Some(update)) => Some((update.cache, update.events)),
                Ok(None) => return rollback(tx).await,
                Err(_) => return unavailable(),
            }
        }
        Change::Active(false) => {
            match user_deactivate::apply_scim(&tx, policy.realm_id, id, cache).await {
                Ok(Some(update)) => Some((update.cache, update.events)),
                Ok(None) => return rollback(tx).await,
                Err(_) => return unavailable(),
            }
        }
    };
    let location = format!("{}{path}", policy.origin);
    let response = match read_user(&tx, &policy, id, &location).await {
        Ok(Some(response)) => response,
        Ok(None) => return rollback(tx).await,
        Err(_) => return unavailable(),
    };
    if let Some((keys, events)) = update {
        let session_cleanup = if deactivating {
            let Some((config, policy)) = deactivation else {
                return unavailable();
            };
            let Ok(database) = state.database.independent_client().await else {
                return unavailable();
            };
            Some((database, config, policy.session_cache_key_prefix.as_deref()))
        } else {
            None
        };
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
        if cache.invalidate(&keys).await.is_err()
            || tx.commit().await.is_err()
            || cache.invalidate(&keys).await.is_err()
        {
            return unavailable();
        }
        if let Some((database, config, prefix)) = session_cleanup
            && let Err(error) = user_deactivate::delete_sessions(
                &database,
                &config.sessions,
                cache,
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
        "SCIM PATCH user {id} scim-client:{:?}:realm:{}",
        policy.client_name, policy.realm_id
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
