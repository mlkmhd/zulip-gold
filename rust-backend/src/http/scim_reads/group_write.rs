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
    respond,
};

const MAX_BODY_BYTES: usize = 4096;
const MAX_MEMBER_IDS: usize = 100;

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
    Rename(i64, RenameGroup),
    Members(i64, MembershipChange),
    Replace(i64, RenameGroup, MembershipChange, Order),
}

enum Order {
    NameFirst,
    MembersFirst,
}

impl Change {
    fn parse_patch(body: &[u8], id: i64, writes: &GroupWrites) -> Option<Self> {
        let [operation] = parse_patch_operations(body)?;
        match operation {
            Operation::WithPath(operation) if operation.path == "displayName" && writes.rename => {
                RenameGroup::parse(operation).map(|rename| Self::Rename(id, rename))
            }
            Operation::WithPath(operation) if writes.membership => {
                MembershipChange::parse(operation).map(|change| Self::Members(id, change))
            }
            Operation::WithoutPath(operation) if operation.op.eq_ignore_ascii_case("replace") => {
                let mut attributes = operation.value.0;
                if let Some(position) = attributes.iter().position(|(name, _)| name == "id") {
                    let (_, value) = attributes.remove(position);
                    if !matches_id(&value, id) {
                        return None;
                    }
                }
                match attributes.as_slice() {
                    [(path, value)] if path == "displayName" && writes.rename => {
                        Some(Self::Rename(id, RenameGroup::from_name(value.as_str()?)?))
                    }
                    [(path, value)] if path == "members" && writes.membership => Some(
                        Self::Members(id, MembershipChange::replacement(value.as_array()?)?),
                    ),
                    [(first_path, first), (second_path, second)]
                        if writes.rename && writes.membership =>
                    {
                        let (name, members, order) =
                            match (first_path.as_str(), second_path.as_str()) {
                                ("displayName", "members") => (first, second, Order::NameFirst),
                                ("members", "displayName") => (second, first, Order::MembersFirst),
                                _ => return None,
                            };
                        Some(Self::Replace(
                            id,
                            RenameGroup::from_name(name.as_str()?)?,
                            MembershipChange::replacement(members.as_array()?)?,
                            order,
                        ))
                    }
                    _ => None,
                }
            }
            _ => None,
        }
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
        let rename = RenameGroup::from_name(&document.display_name)?;
        let members = document.members.as_deref().unwrap_or_default();
        // The Django group adapter retains membership for omitted and empty arrays.
        if members.is_empty() {
            Some(Change::Rename(id, rename))
        } else {
            Some(Change::Replace(
                id,
                rename,
                MembershipChange::replacement(members)?,
                Order::NameFirst,
            ))
        }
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
        Change::Rename(id, rename) => group_rename::prepare(&tx, &policy, id, &rename).await,
        Change::Members(id, change) => group_membership::prepare(&tx, &policy, id, &change).await,
        Change::Replace(id, rename, members, order) => {
            prepare_replacement(&tx, &policy, id, &rename, &members, order).await
        }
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

async fn prepare_replacement(
    tx: &Transaction<'_>,
    policy: &Policy,
    id: i64,
    rename: &RenameGroup,
    members: &MembershipChange,
    order: Order,
) -> Result<Option<Prepared>, tokio_postgres::Error> {
    let (first, last) = match order {
        Order::NameFirst => {
            let Some(first) = group_rename::prepare(tx, policy, id, rename).await? else {
                return Ok(None);
            };
            (
                first,
                group_membership::prepare(tx, policy, id, members).await?,
            )
        }
        Order::MembersFirst => {
            let Some(first) = group_membership::prepare(tx, policy, id, members).await? else {
                return Ok(None);
            };
            (first, group_rename::prepare(tx, policy, id, rename).await?)
        }
    };
    let Some(mut changed) = last else {
        return Ok(None);
    };
    if let Some(mut first) = first.notification {
        if let Some(last) = changed.notification {
            if first.recipients != last.recipients {
                return Ok(None);
            }
            first.events.extend(last.events);
        }
        changed.notification = Some(first);
    }
    Ok(Some(changed))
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
            Some(Change::Replace(17, _, _, Order::NameFirst))
        ));
        assert!(matches!(
            parse(r#"{"members":[],"displayName":"Team","id":17}"#, &writes),
            Some(Change::Replace(17, _, _, Order::MembersFirst))
        ));
        assert!(matches!(
            parse(r#"{"id":17,"displayName":"Team"}"#, &writes),
            Some(Change::Rename(17, _))
        ));
        assert!(matches!(
            parse(r#"{"members":[]}"#, &writes),
            Some(Change::Members(17, _))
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
