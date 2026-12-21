use std::sync::Arc;

use axum::{
    body::to_bytes,
    extract::{Path, Request, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::Value;
use tokio_postgres::Transaction;

use super::{
    GROUPS, Policy, Reads, Resource, fallback, group_create, group_create::NewGroup, group_rename,
    group_rename::RenameGroup, respond,
};

const MAX_BODY_BYTES: usize = 4096;

pub(super) struct Prepared {
    pub(super) id: i64,
    pub(super) response: Vec<u8>,
    pub(super) notification: Option<Notification>,
}

pub(super) struct Notification {
    pub(super) event: Value,
    pub(super) recipients: Vec<i32>,
}

enum Change {
    Create(NewGroup),
    Rename(i64, RenameGroup),
}

pub(super) async fn create(State(state): State<Arc<Reads>>, request: Request) -> Response {
    write(state, request, None).await
}

pub(super) async fn rename(
    State(state): State<Arc<Reads>>,
    Path(raw_id): Path<String>,
    request: Request,
) -> Response {
    let Ok(id) = raw_id.parse::<i64>() else {
        return fallback();
    };
    if id <= 0 || raw_id != id.to_string() {
        return fallback();
    }
    write(state, request, Some(id)).await
}

async fn write(state: Arc<Reads>, request: Request, id: Option<i64>) -> Response {
    let (parts, body) = request.into_parts();
    let path = id.map_or_else(|| GROUPS.to_owned(), |id| format!("{GROUPS}/{id}"));
    if parts.uri.path_and_query().map(|value| value.as_str()) != Some(path.as_str())
        || !parts
            .headers
            .get(header::CONTENT_TYPE)
            .is_some_and(|value| value == "application/scim+json" || value == "application/json")
    {
        return fallback();
    }
    let Some(activity) = &state.group_activity else {
        return fallback();
    };
    let Some(policy) = state.authorized_policy(&parts.headers).await else {
        return fallback();
    };
    let Ok(body) = to_bytes(body, MAX_BODY_BYTES).await else {
        return fallback();
    };
    let change = match id {
        Some(id) => RenameGroup::parse(&body).map(|rename| Change::Rename(id, rename)),
        None => NewGroup::parse(&body).map(Change::Create),
    };
    let Some(change) = change else {
        return fallback();
    };
    let Ok(mut writer) = state.database.writer().await else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let Ok(tx) = writer.transaction().await else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let prepared = match change {
        Change::Rename(id, rename) => group_rename::prepare(&tx, &policy, id, &rename).await,
        Change::Create(group) => group_create::prepare(&tx, &policy, &group).await,
    };
    let prepared = match prepared {
        Ok(Some(prepared)) => prepared,
        Ok(None) => {
            if tx.rollback().await.is_err() {
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            }
            return fallback();
        }
        Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
    };
    let publication = if let Some(notification) = prepared.notification {
        let Some(queues) = activity
            .notification_queues(policy.realm_id, &notification.recipients)
            .await
        else {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        };
        Some((queues, notification.event))
    } else {
        None
    };
    if tx.commit().await.is_err() {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    // Keep the writer guard until publication so local writes emit events in commit order.
    if let Some((queues, event)) = publication
        && let Err(error) = activity.notify_queues(queues, event).await
    {
        eprintln!(
            "Could not confirm SCIM group write {} in realm {}: {error}",
            prepared.id, policy.realm_id
        );
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    eprintln!(
        "SCIM {} group {} scim-client:{:?}:realm:{}",
        parts.method, prepared.id, policy.client_name, policy.realm_id
    );
    let location = format!("{}{GROUPS}/{}", policy.origin, prepared.id);
    let mut response = respond(
        prepared.response,
        &parts.headers,
        Resource::Group.vary(),
        Some(location),
    );
    if id.is_none() {
        *response.status_mut() = StatusCode::CREATED;
    }
    response
}

pub(super) async fn lock_realm(
    tx: &Transaction<'_>,
    policy: &Policy,
) -> Result<bool, tokio_postgres::Error> {
    Ok(tx
        .query_opt(
            "SELECT id FROM zulip.zerver_realm
             WHERE id = $1 AND uuid::text = $2 AND string_id = $3 AND NOT deactivated
             FOR NO KEY UPDATE",
            &[
                &policy.realm_id,
                &policy.realm_uuid,
                &policy.realm_subdomain,
            ],
        )
        .await?
        .is_some())
}

pub(super) async fn active_recipients(
    tx: &Transaction<'_>,
    realm: i32,
) -> Result<Vec<i32>, tokio_postgres::Error> {
    tx.query(
        "SELECT id FROM zulip.zerver_userprofile WHERE realm_id = $1 AND is_active ORDER BY id",
        &[&realm],
    )
    .await?
    .iter()
    .map(|row| row.try_get(0))
    .collect()
}
