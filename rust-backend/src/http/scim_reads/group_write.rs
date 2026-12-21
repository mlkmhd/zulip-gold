use std::sync::Arc;

use axum::{
    body::to_bytes,
    extract::{Request, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::Value;

use super::{GROUPS, Reads, Resource, fallback, group_create, group_create::NewGroup, respond};

const MAX_CREATE_BYTES: usize = 4096;

pub(super) struct Prepared {
    pub(super) id: i64,
    pub(super) response: Vec<u8>,
    pub(super) event: Value,
    pub(super) recipients: Vec<i32>,
}

pub(super) async fn create(State(state): State<Arc<Reads>>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    if parts.uri.path_and_query().map(|value| value.as_str()) != Some(GROUPS)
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
    let Ok(body) = to_bytes(body, MAX_CREATE_BYTES).await else {
        return fallback();
    };
    let Some(group) = NewGroup::parse(&body) else {
        return fallback();
    };
    let Ok(mut writer) = state.database.writer().await else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let Ok(tx) = writer.transaction().await else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let prepared = match group_create::prepare(&tx, &policy, &group).await {
        Ok(Some(prepared)) => prepared,
        Ok(None) => {
            if tx.rollback().await.is_err() {
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            }
            return fallback();
        }
        Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
    };
    let Some(queues) = activity
        .notification_queues(policy.realm_id, &prepared.recipients)
        .await
    else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    if tx.commit().await.is_err() {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    drop(writer);
    if let Err(error) = activity.notify_queues(queues, prepared.event).await {
        eprintln!(
            "Could not confirm SCIM group creation {} in realm {}: {error}",
            prepared.id, policy.realm_id
        );
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    eprintln!(
        "SCIM created group {} scim-client:{:?}:realm:{}",
        prepared.id, policy.client_name, policy.realm_id
    );
    let location = format!("{}{GROUPS}/{}", policy.origin, prepared.id);
    let mut response = respond(
        prepared.response,
        &parts.headers,
        Resource::Group.vary(),
        Some(location),
    );
    *response.status_mut() = StatusCode::CREATED;
    response
}
