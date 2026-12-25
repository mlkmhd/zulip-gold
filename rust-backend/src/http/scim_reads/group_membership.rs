use std::collections::BTreeSet;

use tokio_postgres::Transaction;

use super::super::group_membership_write::{
    change_direct_members, has_billing_or_metadata_effects,
};
use super::{
    MAX_GROUP_ROWS, Policy,
    group_write::{
        Notification, Prepared, active_recipients, lock_realm, member_ids, members_in_realm,
    },
    patch::PatchOperation,
    read_group,
};

enum Operation {
    Add,
    Remove,
    Replace,
}

pub(super) struct MembershipChange {
    operation: Operation,
    members: Vec<i32>,
}

impl MembershipChange {
    pub(super) fn replacement(members: &[serde_json::Value]) -> Option<Self> {
        Some(Self {
            operation: Operation::Replace,
            members: member_ids(members)?,
        })
    }

    pub(super) fn parse(patch: PatchOperation) -> Option<Self> {
        let operation = match patch.op.to_ascii_lowercase().as_str() {
            "add" => Operation::Add,
            "remove" => Operation::Remove,
            "replace" => Operation::Replace,
            _ => return None,
        };
        let members = if patch.path == "members" {
            match patch.value.as_ref() {
                Some(value) => member_ids(value.as_array()?)?,
                None if !matches!(operation, Operation::Replace) => Vec::new(),
                None => return None,
            }
        } else if matches!(operation, Operation::Remove) {
            // Okta sends a value path for a single membership removal.
            let value = patch
                .path
                .strip_prefix("members[value eq \"")?
                .strip_suffix("\"]")?;
            if !value.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            let id: i32 = value.parse().ok()?;
            if id <= 0 {
                return None;
            }
            vec![id]
        } else {
            return None;
        };
        Some(Self { operation, members })
    }
}

pub(super) async fn prepare(
    tx: &Transaction<'_>,
    policy: &Policy,
    id: i64,
    change: &MembershipChange,
) -> Result<Option<Prepared>, tokio_postgres::Error> {
    if !lock_realm(tx, policy).await? {
        return Ok(None);
    }
    let realm = policy.realm_id;
    let Some(settings) = tx.query_opt(
        "SELECT r.workplace_users_group_id FROM zulip.zerver_namedusergroup g
         JOIN zulip.zerver_usergroup base ON base.id = g.usergroup_ptr_id AND base.realm_id = g.realm_id
         JOIN zulip.zerver_realm r ON r.id = g.realm_id
         WHERE g.realm_id = $1 AND g.usergroup_ptr_id = $2 AND NOT g.is_system_group AND NOT g.deactivated
         FOR UPDATE OF g, base",
        &[&realm, &id],
    ).await? else {
        return Ok(None);
    };
    let workplace: i64 = settings.try_get(0)?;
    if members_in_realm(tx, realm, &change.members).await?.len() != change.members.len() {
        return Ok(None);
    }
    let rows = tx
        .query(
            "SELECT m.user_profile_id, u.realm_id, u.is_active FROM zulip.zerver_usergroupmembership m
         LEFT JOIN zulip.zerver_userprofile u ON u.id = m.user_profile_id
         WHERE m.user_group_id = $1 LIMIT $2",
            &[&id, &(MAX_GROUP_ROWS + 1)],
        )
        .await?;
    if rows.len() as i64 > MAX_GROUP_ROWS {
        return Ok(None);
    }
    let mut current = BTreeSet::new();
    let mut inactive = BTreeSet::new();
    for row in rows {
        if row.try_get::<_, Option<i32>>("realm_id")? != Some(realm) {
            return Ok(None);
        }
        let members = if row.try_get::<_, bool>("is_active")? {
            &mut current
        } else {
            &mut inactive
        };
        members.insert(row.try_get("user_profile_id")?);
    }
    let requested = BTreeSet::from_iter(change.members.iter().copied());
    let (removed, added): (Vec<i32>, Vec<i32>) = match change.operation {
        Operation::Add => (
            Vec::new(),
            requested.difference(&current).copied().collect(),
        ),
        Operation::Remove => (
            current.intersection(&requested).copied().collect(),
            Vec::new(),
        ),
        Operation::Replace => (
            current.difference(&requested).copied().collect(),
            requested.difference(&current).copied().collect(),
        ),
    };
    // Django computes changes from active members and keeps inactive rows on replacement.
    if added.iter().any(|id| inactive.contains(id)) {
        return Ok(None);
    }
    let notification = if removed.is_empty() && added.is_empty() {
        None
    } else {
        if has_billing_or_metadata_effects(tx, id, workplace, realm).await? {
            return Ok(None);
        }
        let recipients = active_recipients(tx, realm).await?;
        if recipients.is_empty() {
            return Ok(None);
        }
        let mut events = Vec::new();
        for (ids, add) in [(&removed, false), (&added, true)] {
            if !ids.is_empty() {
                events.push(change_direct_members(tx, realm, id, None, ids, add).await?);
            }
        }
        Some(Notification { events, recipients })
    };
    let Some(response) = read_group(tx, policy, id).await? else {
        return Ok(None);
    };
    Ok(Some(Prepared {
        id,
        response,
        notification,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_supported_membership_patch_shapes() {
        let parse =
            |value: &str| PatchOperation::parse(value.as_bytes()).and_then(MembershipChange::parse);
        assert!(
            parse(r#"{"Operations":[{"op":"remove","path":"members[value eq \"37\"]"}]}"#)
                .is_some_and(|change| matches!(change.operation, Operation::Remove)
                    && change.members == [37])
        );
        assert!(
            parse(r#"{"Operations":[{"op":"replace","path":"members","value":[]}]}"#)
                .is_some_and(|change| matches!(change.operation, Operation::Replace)
                    && change.members.is_empty())
        );
        assert!(parse(r#"{"Operations":[{"op":"replace","path":"members"}]}"#).is_none());
        assert!(
            parse(r#"{"Operations":[{"op":"remove","path":"members[value ne \"37\"]"}]}"#)
                .is_none()
        );
    }
}
