use serde_json::json;
use tokio_postgres::{Transaction, error::SqlState};

use super::super::group_metadata_write::supported_name;
use super::{
    Policy,
    group_write::{Notification, Preparation, Prepared, active_recipients, lock_realm},
    patch::PatchOperation,
    read_group,
};

pub(super) struct RenameGroup(String);

impl RenameGroup {
    pub(super) fn from_name(name: &str) -> Option<Self> {
        supported_name(name).then(|| Self(name.to_owned()))
    }

    pub(super) fn parse(operation: PatchOperation) -> Option<Self> {
        if !operation.op.eq_ignore_ascii_case("replace") || operation.path != "displayName" {
            return None;
        }
        Self::from_name(operation.value.as_ref()?.as_str()?)
    }
}

pub(super) async fn prepare(
    tx: &Transaction<'_>,
    policy: &Policy,
    id: i64,
    change: &RenameGroup,
) -> Result<Preparation, tokio_postgres::Error> {
    if !lock_realm(tx, policy).await? {
        return Ok(Preparation::Declined);
    }
    let realm = policy.realm_id;
    let Some(row) = tx.query_opt(
        "SELECT g.name, EXISTS (
             SELECT 1 FROM zulip.zerver_namedusergroup
             WHERE realm_id = $1 AND name = $3
         ) AS name_taken
         FROM zulip.zerver_namedusergroup g
         JOIN zulip.zerver_usergroup base ON base.id = g.usergroup_ptr_id AND base.realm_id = g.realm_id
         WHERE g.realm_id = $1 AND g.usergroup_ptr_id = $2 AND NOT g.is_system_group AND NOT g.deactivated
         FOR NO KEY UPDATE OF g, base",
        &[&realm, &id, &change.0],
    ).await? else {
        return Ok(Preparation::Declined);
    };
    let old_name: &str = row.try_get(0)?;
    let notification = if old_name == change.0 {
        None
    } else {
        if row.try_get("name_taken")? {
            return Ok(Preparation::NameConflict(change.0.clone()));
        }
        let recipients = active_recipients(tx, realm).await?;
        if recipients.is_empty() {
            return Ok(Preparation::Declined);
        }
        let change_result = tx.execute(
            "UPDATE zulip.zerver_namedusergroup SET name = $3 WHERE realm_id = $1 AND usergroup_ptr_id = $2
             AND NOT EXISTS (SELECT 1 FROM zulip.zerver_namedusergroup WHERE realm_id = $1 AND name = $3)",
            &[&realm, &id, &change.0],
        ).await;
        match change_result {
            Ok(0) => return Ok(Preparation::Declined),
            Ok(_) => (),
            Err(error) if error.code() == Some(&SqlState::UNIQUE_VIOLATION) => {
                return Ok(Preparation::Declined);
            }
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
            events: vec![json!({
                "type": "user_group", "op": "update", "group_id": id,
                "data": {"name": change.0}, "deactivated": false,
            })],
            recipients,
        })
    };
    let Some(response) = read_group(tx, policy, id).await? else {
        return Ok(Preparation::Declined);
    };
    Ok(Preparation::Ready(Prepared {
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
        let parse =
            |value: &str| PatchOperation::parse(value.as_bytes()).and_then(RenameGroup::parse);
        assert!(
            parse(r#"{"Operations":[{"op":"REPLACE","path":"displayName","value":"Core 📦"}]}"#)
                .is_some()
        );
        for unsupported in [
            r#"{"Operations":[{"op":"replace","path":"members","value":"Core group"}]}"#,
            r#"{"Operations":[{"op":"add","path":"displayName","value":"Core group"}]}"#,
            r#"{"Operations":[{"op":"replace","path":"displayName","value":""}]}"#,
            r#"{"Operations":[{"op":"replace","path":"displayName","value":"role:internal"}]}"#,
        ] {
            assert!(parse(unsupported).is_none());
        }
    }
}
