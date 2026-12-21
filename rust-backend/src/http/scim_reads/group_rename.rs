use serde::Deserialize;
use serde_json::json;
use tokio_postgres::{Transaction, error::SqlState};

use super::super::group_metadata_write::supported_name;
use super::{
    Policy,
    group_write::{Notification, Prepared, active_recipients, lock_realm},
    read_group,
};

const PATCH_SCHEMA: &str = "urn:ietf:params:scim:api:messages:2.0:PatchOp";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Patch {
    schemas: Option<[String; 1]>,
    #[serde(rename = "Operations")]
    operations: [Operation; 1],
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Operation {
    op: String,
    path: String,
    value: String,
}

pub(super) struct RenameGroup(String);

impl RenameGroup {
    pub(super) fn parse(body: &[u8]) -> Option<Self> {
        let patch: Patch = serde_json::from_slice(body).ok()?;
        let [operation] = patch.operations;
        if patch
            .schemas
            .is_some_and(|schemas| schemas[0] != PATCH_SCHEMA)
            || !operation.op.eq_ignore_ascii_case("replace")
            || operation.path != "displayName"
            || !supported_name(&operation.value)
        {
            return None;
        }
        Some(Self(operation.value))
    }
}

pub(super) async fn prepare(
    tx: &Transaction<'_>,
    policy: &Policy,
    id: i64,
    change: &RenameGroup,
) -> Result<Option<Prepared>, tokio_postgres::Error> {
    if !lock_realm(tx, policy).await? {
        return Ok(None);
    }
    let realm = policy.realm_id;
    let Some(row) = tx.query_opt(
        "SELECT g.name FROM zulip.zerver_namedusergroup g
         JOIN zulip.zerver_usergroup base ON base.id = g.usergroup_ptr_id AND base.realm_id = g.realm_id
         WHERE g.realm_id = $1 AND g.usergroup_ptr_id = $2 AND NOT g.is_system_group AND NOT g.deactivated
         FOR NO KEY UPDATE OF g, base",
        &[&realm, &id],
    ).await? else {
        return Ok(None);
    };
    let old_name: &str = row.try_get(0)?;
    let notification = if old_name == change.0 {
        None
    } else {
        let recipients = active_recipients(tx, realm).await?;
        if recipients.is_empty() {
            return Ok(None);
        }
        let change_result = tx.execute(
            "UPDATE zulip.zerver_namedusergroup SET name = $3 WHERE realm_id = $1 AND usergroup_ptr_id = $2
             AND NOT EXISTS (SELECT 1 FROM zulip.zerver_namedusergroup WHERE realm_id = $1 AND name = $3)",
            &[&realm, &id, &change.0],
        ).await;
        match change_result {
            Ok(0) => return Ok(None),
            Ok(_) => (),
            Err(error) if error.code() == Some(&SqlState::UNIQUE_VIOLATION) => return Ok(None),
            Err(error) => return Err(error),
        }
        let audit = json!({"1": old_name, "2": change.0}).to_string();
        tx.execute(
            "INSERT INTO zulip.zerver_realmauditlog
                 (realm_id, event_type, event_time, extra_data, backfilled, modified_user_group_id)
             VALUES ($1, 720, clock_timestamp(), $3::text::jsonb, false, $2)",
            &[&realm, &id, &audit],
        )
        .await?;
        Some(Notification {
            event: json!({
                "type": "user_group", "op": "update", "group_id": id,
                "data": {"name": change.0}, "deactivated": false,
            }),
            recipients,
        })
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
    fn limits_native_patches_to_a_single_display_name_replacement() {
        assert!(
            RenameGroup::parse(
                r#"{"Operations":[{"op":"REPLACE","path":"displayName","value":"Core 📦"}]}"#
                    .as_bytes()
            )
            .is_some()
        );
        for unsupported in [
            r#"{"Operations":[{"op":"replace","path":"members","value":"Core group"}]}"#,
            r#"{"Operations":[{"op":"add","path":"displayName","value":"Core group"}]}"#,
            r#"{"Operations":[{"op":"replace","path":"displayName","value":""}]}"#,
            r#"{"Operations":[{"op":"replace","path":"displayName","value":"role:internal"}]}"#,
        ] {
            assert!(RenameGroup::parse(unsupported.as_bytes()).is_none());
        }
    }
}
