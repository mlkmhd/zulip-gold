use serde::Deserialize;
use serde_json::Value;
use tokio_postgres::Transaction;

use super::super::{
    group_create_write::{ManagedGroup, create_managed_group},
    group_metadata_write::supported_name,
};
use super::{
    GROUP_SCHEMA, Policy,
    group_write::{
        Notification, Preparation, Prepared, active_recipients, lock_realm, member_ids,
        members_in_realm,
    },
    read_group,
};

const DESCRIPTION: &str = "Created from SCIM";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct GroupDocument {
    schemas: Option<[String; 1]>,
    display_name: String,
    members: Option<Vec<Value>>,
}

pub(super) struct NewGroup {
    display_name: String,
    members: Vec<i32>,
}

impl NewGroup {
    pub(super) fn parse(body: &[u8]) -> Option<Self> {
        let input: GroupDocument = serde_json::from_slice(body).ok()?;
        let members = member_ids(input.members.as_deref().unwrap_or_default())?;
        if input
            .schemas
            .as_ref()
            .is_some_and(|schemas| schemas[0] != GROUP_SCHEMA)
            || !supported_name(&input.display_name)
        {
            return None;
        }
        Some(Self {
            display_name: input.display_name,
            members,
        })
    }
}

pub(super) async fn prepare(
    tx: &Transaction<'_>,
    policy: &Policy,
    group: &NewGroup,
) -> Result<Preparation, tokio_postgres::Error> {
    let realm = policy.realm_id;
    if !lock_realm(tx, policy).await? {
        return Ok(Preparation::Declined);
    }
    let Some(settings) = tx.query_opt(
        "SELECT n.usergroup_ptr_id, e.usergroup_ptr_id, EXISTS (
             SELECT 1 FROM zulip.zerver_namedusergroup g WHERE g.realm_id = $1 AND g.name = $2
         ) AS name_taken
         FROM zulip.zerver_namedusergroup n JOIN zulip.zerver_namedusergroup e ON e.realm_id = n.realm_id
         WHERE n.realm_id = $1 AND n.name = 'role:nobody' AND e.name = 'role:everyone'
           AND n.is_system_group AND e.is_system_group AND NOT n.deactivated AND NOT e.deactivated",
        &[&realm, &group.display_name],
    ).await? else {
        return Ok(Preparation::Declined);
    };
    if settings.try_get("name_taken")? {
        return Ok(Preparation::NameConflict(group.display_name.clone()));
    }
    let nobody: i64 = settings.try_get(0)?;
    let everyone: i64 = settings.try_get(1)?;
    let recipients = active_recipients(tx, realm).await?;
    if recipients.is_empty() {
        return Ok(Preparation::Declined);
    }
    let members = members_in_realm(tx, realm, &group.members).await?;
    if members.len() != group.members.len() {
        return Ok(Preparation::Declined);
    }
    let Some((id, event)) = create_managed_group(
        tx,
        realm,
        ManagedGroup {
            name: &group.display_name,
            description: DESCRIPTION,
            members: &members,
            nobody,
            everyone,
            managers: nobody,
        },
    )
    .await?
    else {
        return Ok(Preparation::Declined);
    };
    let Some(response) = read_group(tx, policy, id).await? else {
        return Ok(Preparation::Declined);
    };
    Ok(Preparation::Ready(Prepared {
        id,
        response,
        notification: Some(Notification {
            events: vec![event],
            recipients,
        }),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_and_deduplicates_initial_members() {
        assert!(NewGroup::parse(br#"{"displayName":"Work team","members":[]}"#).is_some());
        assert!(NewGroup::parse(br#"{"displayName":"Work team"}"#).is_some());
        let with_members = NewGroup::parse(
            br#"{"displayName":"Work team","members":[{"value":"3"},{"value":"1"},{"value":"3"}]}"#,
        )
        .unwrap();
        assert_eq!(with_members.members, [1, 3]);
        for unsupported in [
            r#"{"displayName":"Work team","members":[{"value":"-3"}]}"#,
            r#"{"displayName":"Work team","members":[{"display":"Alice"}]}"#,
            r#"{"displayName":"Work team","schemas":["invalid"]}"#,
            r#"{"displayName":"role:reserved"}"#,
        ] {
            assert!(NewGroup::parse(unsupported.as_bytes()).is_none());
        }
    }
}
