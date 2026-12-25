use serde::Deserialize;
use serde_json::{Value, json};
use tokio_postgres::Transaction;

use super::super::group_metadata_write::supported_name;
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
    let id: i64 = tx
        .query_one(
            "INSERT INTO zulip.zerver_usergroup (realm_id) VALUES ($1) RETURNING id",
            &[&realm],
        )
        .await?
        .try_get(0)?;
    let Some(added) = tx.query_opt(
        "INSERT INTO zulip.zerver_namedusergroup
             (usergroup_ptr_id, name, description, is_system_group, realm_id, creator_id, date_created,
              can_add_members_group_id, can_join_group_id, can_leave_group_id,
              can_manage_group_id, can_mention_group_id, can_remove_members_group_id)
         VALUES ($1, $2, $3, false, $4, NULL, clock_timestamp(), $5, $5, $6, $5, $6, $5)
         ON CONFLICT (realm_id, name) DO NOTHING
         RETURNING trunc(extract(epoch FROM date_created))::bigint",
        &[&id, &group.display_name, &DESCRIPTION, &realm, &nobody, &everyone],
    ).await? else {
        return Ok(Preparation::Declined);
    };
    let date_created: i64 = added.try_get(0)?;
    if !members.is_empty() {
        tx.execute(
            "INSERT INTO zulip.zerver_usergroupmembership (user_group_id, user_profile_id)
             SELECT $1::bigint, id FROM unnest($2::integer[]) AS id",
            &[&id, &members],
        )
        .await?;
    }
    tx.execute(
        "WITH audit AS (SELECT clock_timestamp() AS ts)
         INSERT INTO zulip.zerver_realmauditlog
             (realm_id, event_type, event_time, extra_data, backfilled, modified_user_group_id, modified_user_id)
         SELECT $1::integer, 701, ts, '{}'::jsonb, false, $2::bigint, NULL::integer FROM audit
         UNION ALL
         SELECT $1::integer, 703, ts, '{}'::jsonb, false, $2::bigint, id
         FROM audit CROSS JOIN unnest($3::integer[]) AS id",
        &[&realm, &id, &members],
    )
    .await?;
    let Some(response) = read_group(tx, policy, id).await? else {
        return Ok(Preparation::Declined);
    };
    let event = json!({
        "type": "user_group", "op": "add", "for_reactivation": false,
        "group": {
            "id": id, "name": group.display_name, "description": DESCRIPTION,
            "creator_id": null, "date_created": date_created, "is_system_group": false,
            "deactivated": false, "members": members, "direct_subgroup_ids": [],
            "can_add_members_group": nobody, "can_join_group": nobody,
            "can_leave_group": everyone, "can_manage_group": nobody,
            "can_mention_group": everyone, "can_remove_members_group": nobody,
        },
    });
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
