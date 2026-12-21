use std::sync::Arc;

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
use crate::http::user_name_write::{supported_name, write_name};

const MAX_BODY_BYTES: usize = 4096;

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
    let (Some(activity), Some(cache)) = (&state.write_activity, &state.user_name_cache) else {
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
    if !operation.op.eq_ignore_ascii_case("replace") || operation.path != "name.formatted" {
        return fallback();
    }
    let Some(raw_name) = operation.value.as_ref().and_then(serde_json::Value::as_str) else {
        return fallback();
    };
    let Some(name) = supported_name(raw_name) else {
        return fallback();
    };
    if name.is_empty() && !raw_name.is_empty() {
        return fallback();
    }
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
    let Ok(old_name) = profile.try_get::<_, &str>("full_name") else {
        return unavailable();
    };
    let change = if name.is_empty() || name == old_name {
        None
    } else {
        match profile.try_get::<_, bool>("is_active") {
            Ok(true) => return rollback(tx).await,
            Ok(false) => (),
            Err(_) => return unavailable(),
        }
        let Ok(change) = write_name(&tx, &profile, policy.realm_id, None, name).await else {
            return unavailable();
        };
        Some(change)
    };
    let location = format!("{}{path}", policy.origin);
    let response = match read_user(&tx, &policy, id, &location).await {
        Ok(Some(response)) => response,
        Ok(None) => return rollback(tx).await,
        Err(_) => return unavailable(),
    };
    if let Some((keys, recipients, event)) = change {
        let Some(queues) = activity
            .notification_queues(policy.realm_id, &recipients)
            .await
        else {
            return unavailable();
        };
        if cache.invalidate(&keys).await.is_err()
            || tx.commit().await.is_err()
            || cache.invalidate(&keys).await.is_err()
        {
            return unavailable();
        }
        // Keep the writer guard until publication so local writes emit events in commit order.
        if let Err(error) = activity.notify_queues(queues, event).await {
            eprintln!("Could not confirm SCIM name change for user {id}: {error}");
            return unavailable();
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
                EXISTS(SELECT 1 FROM zulip.zerver_namedusergroup permission
                       WHERE permission.usergroup_ptr_id = r.can_access_all_users_group_id
                         AND permission.realm_id = r.id AND permission.is_system_group
                         AND permission.name = 'role:everyone') AS public_profiles
         FROM zulip.zerver_userprofile u JOIN zulip.zerver_realm r ON r.id = u.realm_id
         WHERE r.id = $1 AND u.id = $2 AND NOT u.is_bot AND NOT r.require_unique_names
         FOR NO KEY UPDATE OF u",
        &[&policy.realm_id, &id],
    )
    .await
}
