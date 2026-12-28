use std::sync::Arc;

use axum::{
    body::to_bytes,
    extract::{Path, Request, State},
    http::{Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::Value;
use tokio_postgres::Transaction;

use super::{
    GROUP_SCHEMA, GROUPS, GroupWrites, Policy, Reads, Resource, fallback, group_create,
    group_create::NewGroup,
    group_membership,
    group_membership::MembershipChange,
    group_rename,
    group_rename::RenameGroup,
    patch::{Operation, parse_patch_operations},
    reject_group_write, respond, scim_error_response,
};

const MAX_BODY_BYTES: usize = 4096;
const MAX_MEMBER_IDS: usize = 100;
const MAX_PATCH_UPDATES: usize = 16;

pub(super) struct Prepared {
    pub(super) id: i64,
    pub(super) response: Vec<u8>,
    pub(super) notification: Option<Notification>,
}

pub(super) struct Notification {
    pub(super) events: Vec<Value>,
    pub(super) recipients: Vec<i32>,
}

enum Change {
    Create(NewGroup),
    Update(i64, Vec<Update>),
}

pub(super) enum Preparation {
    Ready(Prepared),
    Declined,
    NameConflict(String),
}

impl From<Option<Prepared>> for Preparation {
    fn from(prepared: Option<Prepared>) -> Self {
        prepared.map_or(Self::Declined, Self::Ready)
    }
}

enum Update {
    Rename(RenameGroup),
    Members(MembershipChange),
}

impl Change {
    fn parse_patch(body: &[u8], id: i64, writes: &GroupWrites) -> Option<Self> {
        let operations: Vec<Operation> = parse_patch_operations(body)?;
        let mut updates = Vec::new();
        for operation in operations {
            match operation {
                Operation::WithPath(operation)
                    if operation.path == "displayName" && writes.rename =>
                {
                    updates.push(Update::Rename(RenameGroup::parse(operation)?));
                }
                Operation::WithPath(operation) if writes.membership => {
                    updates.push(Update::Members(MembershipChange::parse(operation)?));
                }
                Operation::WithoutPath(operation)
                    if operation.op.eq_ignore_ascii_case("replace") =>
                {
                    let before = updates.len();
                    for (path, value) in operation.value.0 {
                        match path.as_str() {
                            "id" if matches_id(&value, id) => (),
                            "displayName" if writes.rename => {
                                updates
                                    .push(Update::Rename(RenameGroup::from_name(value.as_str()?)?));
                            }
                            "members" if writes.membership => {
                                updates.push(Update::Members(MembershipChange::replacement(
                                    value.as_array()?,
                                )?));
                            }
                            _ => return None,
                        }
                    }
                    if updates.len() == before {
                        return None;
                    }
                }
                _ => return None,
            }
            if updates.len() > MAX_PATCH_UPDATES {
                return None;
            }
        }
        (!updates.is_empty()).then_some(Self::Update(id, updates))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Put {
    schemas: [String; 1],
    id: Option<Value>,
    display_name: String,
    members: Option<Vec<Value>>,
}

impl Put {
    fn parse(body: &[u8], id: i64) -> Option<Change> {
        let document: Self = serde_json::from_slice(body).ok()?;
        if document.schemas[0] != GROUP_SCHEMA
            || document
                .id
                .as_ref()
                .is_some_and(|value| !matches_id(value, id))
        {
            return None;
        }
        let mut updates = vec![Update::Rename(RenameGroup::from_name(
            &document.display_name,
        )?)];
        let members = document.members.as_deref().unwrap_or_default();
        // The Django group adapter retains membership for omitted and empty arrays.
        if !members.is_empty() {
            updates.push(Update::Members(MembershipChange::replacement(members)?));
        }
        Some(Change::Update(id, updates))
    }
}

fn matches_id(value: &Value, id: i64) -> bool {
    value.as_i64() == Some(id) || value.as_str().is_some_and(|value| value == id.to_string())
}

pub(super) async fn create(State(state): State<Arc<Reads>>, request: Request) -> Response {
    write(state, request, None).await
}

pub(super) async fn update(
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
    let Some(activity) = &state.write_activity else {
        return fallback();
    };
    let Some(policy) = state.authorized_policy(&parts.headers).await else {
        return fallback();
    };
    if state.group_writes.require_policy && !policy.group_writes {
        return fallback();
    }
    let Ok(body) = to_bytes(body, MAX_BODY_BYTES).await else {
        return fallback();
    };
    let change = match id {
        Some(id) if parts.method == Method::PUT => Put::parse(&body, id),
        Some(id) => Change::parse_patch(&body, id, &state.group_writes),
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
        Change::Update(id, updates) => prepare_updates(&tx, &policy, id, updates).await,
        Change::Create(group) => group_create::prepare(&tx, &policy, &group).await,
    };
    let prepared = match prepared {
        Ok(Preparation::Ready(prepared)) => prepared,
        Ok(Preparation::NameConflict(name)) => {
            if tx.rollback().await.is_err() {
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            }
            return scim_error_response(
                StatusCode::CONFLICT,
                format!("Group name already in use: {name}"),
                Some("uniqueness"),
                &parts.headers,
                Resource::Group.vary(),
            );
        }
        Ok(Preparation::Declined) => {
            if tx.rollback().await.is_err() {
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            }
            if let Some(id) = id {
                return reject_group_write(
                    &*writer,
                    &policy,
                    id,
                    &parts.method,
                    &path,
                    &parts.headers,
                )
                .await;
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
        Some((queues, notification.events))
    } else {
        None
    };
    if tx.commit().await.is_err() {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    // Keep the writer guard until publication so local writes emit events in commit order.
    if let Some((queues, events)) = publication {
        for event in events {
            if let Err(error) = activity.notify_queues(queues.clone(), event).await {
                eprintln!(
                    "Could not confirm SCIM group write {} in realm {}: {error}",
                    prepared.id, policy.realm_id
                );
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            }
        }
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

async fn prepare_updates(
    tx: &Transaction<'_>,
    policy: &Policy,
    id: i64,
    updates: Vec<Update>,
) -> Result<Preparation, tokio_postgres::Error> {
    let mut result = None;
    let mut notification: Option<Notification> = None;
    for update in updates {
        let prepared = match update {
            Update::Rename(rename) => group_rename::prepare(tx, policy, id, &rename).await?,
            Update::Members(members) => group_membership::prepare(tx, policy, id, &members)
                .await?
                .into(),
        };
        let Preparation::Ready(mut prepared) = prepared else {
            return Ok(prepared);
        };
        if let Some(step) = prepared.notification.take() {
            if let Some(previous) = &mut notification {
                if previous.recipients != step.recipients {
                    return Ok(Preparation::Declined);
                }
                previous.events.extend(step.events);
            } else {
                notification = Some(step);
            }
        }
        result = Some(prepared);
    }
    Ok(result
        .map(|mut prepared| {
            prepared.notification = notification;
            prepared
        })
        .into())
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

pub(super) fn member_ids(members: &[Value]) -> Option<Vec<i32>> {
    if members.len() > MAX_MEMBER_IDS {
        return None;
    }
    let mut ids = members
        .iter()
        .map(|member| {
            let id = member.get("value")?.as_str()?.parse().ok()?;
            (id > 0).then_some(id)
        })
        .collect::<Option<Vec<i32>>>()?;
    ids.sort_unstable();
    ids.dedup();
    Some(ids)
}

pub(super) async fn members_in_realm(
    tx: &Transaction<'_>,
    realm: i32,
    ids: &[i32],
) -> Result<Vec<i32>, tokio_postgres::Error> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    tx.query(
        "SELECT id FROM zulip.zerver_userprofile
         WHERE realm_id = $1 AND id = ANY($2::integer[]) FOR SHARE",
        &[&realm, &ids],
    )
    .await?
    .iter()
    .map(|row| row.try_get(0))
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn patch_parses_bounded_sequences_without_skipping_unsupported_operations() {
        let writes = GroupWrites {
            rename: true,
            membership: true,
            ..GroupWrites::default()
        };
        let parse = |operations: &[Value]| {
            Change::parse_patch(
                &serde_json::to_vec(&json!({"Operations": operations})).unwrap(),
                17,
                &writes,
            )
        };
        let add = json!({"op":"add","path":"members","value":[{"value":"5"}]});
        let remove = json!({"op":"remove","path":"members[value eq \"7\"]"});
        let replace = json!({"op":"replace","value":{"displayName":"Team","members":[]}});
        assert!(matches!(
            parse(&[add.clone(), remove, replace]),
            Some(Change::Update(17, updates)) if matches!(
                updates.as_slice(),
                [Update::Members(_), Update::Members(_), Update::Rename(_), Update::Members(_)]
            )
        ));
        let largest = vec![add.clone(); MAX_PATCH_UPDATES];
        assert!(parse(&largest).is_some());
        assert!(parse(&vec![add.clone(); MAX_PATCH_UPDATES + 1]).is_none());
        assert!(
            parse(&[
                add,
                json!({"op":"replace","path":"externalId","value":"42"})
            ])
            .is_none()
        );
        assert!(parse(&[]).is_none());
    }

    #[test]
    fn pathless_group_replacement_preserves_attribute_order_and_write_switches() {
        let writes = GroupWrites {
            rename: true,
            membership: true,
            ..GroupWrites::default()
        };
        let parse = |value, writes| {
            Change::parse_patch(
                format!(r#"{{"Operations":[{{"op":"replace","value":{value}}}]}}"#).as_bytes(),
                17,
                writes,
            )
        };
        let name_first = r#"{"id":"17","displayName":"Team","members":[]}"#;
        assert!(matches!(
            parse(name_first, &writes),
            Some(Change::Update(17, updates)) if matches!(updates.as_slice(), [Update::Rename(_), Update::Members(_)])
        ));
        assert!(matches!(
            parse(r#"{"members":[],"displayName":"Team","id":17}"#, &writes),
            Some(Change::Update(17, updates)) if matches!(updates.as_slice(), [Update::Members(_), Update::Rename(_)])
        ));
        assert!(matches!(
            parse(r#"{"id":17,"displayName":"Team"}"#, &writes),
            Some(Change::Update(17, updates)) if matches!(updates.as_slice(), [Update::Rename(_)])
        ));
        assert!(matches!(
            parse(r#"{"members":[]}"#, &writes),
            Some(Change::Update(17, updates)) if matches!(updates.as_slice(), [Update::Members(_)])
        ));
        for value in [
            r#"{"id":18,"displayName":"Team"}"#,
            r#"{"members":null,"displayName":"Team"}"#,
            r#"{"members":[],"members":[]}"#,
            r#"{"displayName":"Team","members":[],"externalId":"42"}"#,
            r#"{"id":17}"#,
        ] {
            assert!(parse(value, &writes).is_none(), "{value}");
        }
        assert!(
            parse(
                name_first,
                &GroupWrites {
                    membership: false,
                    ..writes
                }
            )
            .is_none()
        );
    }
}
