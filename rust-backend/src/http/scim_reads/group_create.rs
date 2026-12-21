use serde::Deserialize;
use serde_json::{Value, json};
use tokio_postgres::Transaction;

use super::super::group_metadata_write::supported_name;
use super::{GROUP_SCHEMA, Policy, group_write::Prepared, read_group};

const MAX_INITIAL_MEMBERS: usize = 100;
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
        let members = input.members.unwrap_or_default();
        if input
            .schemas
            .as_ref()
            .is_some_and(|schemas| schemas[0] != GROUP_SCHEMA)
            || !supported_name(&input.display_name)
            || members.len() > MAX_INITIAL_MEMBERS
        {
            return None;
        }
        let mut members = members
            .iter()
            .map(|member| {
                let id = member.get("value")?.as_str()?.parse().ok()?;
                (id > 0).then_some(id)
            })
            .collect::<Option<Vec<i32>>>()?;
        members.sort_unstable();
        members.dedup();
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
) -> Result<Option<Prepared>, tokio_postgres::Error> {
    let realm = policy.realm_id;
    let Some(_) = tx
        .query_opt(
            "SELECT id FROM zulip.zerver_realm
         WHERE id = $1 AND uuid::text = $2 AND string_id = $3 AND NOT deactivated
         FOR NO KEY UPDATE",
            &[&realm, &policy.realm_uuid, &policy.realm_subdomain],
        )
        .await?
    else {
        return Ok(None);
    };
    let Some(settings) = tx.query_opt(
        "SELECT n.usergroup_ptr_id, e.usergroup_ptr_id
         FROM zulip.zerver_namedusergroup n JOIN zulip.zerver_namedusergroup e ON e.realm_id = n.realm_id
         WHERE n.realm_id = $1 AND n.name = 'role:nobody' AND e.name = 'role:everyone'
           AND n.is_system_group AND e.is_system_group AND NOT n.deactivated AND NOT e.deactivated
           AND NOT EXISTS (
               SELECT 1 FROM zulip.zerver_namedusergroup g WHERE g.realm_id = $1 AND g.name = $2
           )",
        &[&realm, &group.display_name],
    ).await? else {
        return Ok(None);
    };
    let nobody: i64 = settings.try_get(0)?;
    let everyone: i64 = settings.try_get(1)?;
    let recipients: Vec<i32> = tx
        .query(
            "SELECT id FROM zulip.zerver_userprofile WHERE realm_id = $1 AND is_active ORDER BY id",
            &[&realm],
        )
        .await?
        .iter()
        .map(|row| row.try_get(0))
        .collect::<Result<_, _>>()?;
    if recipients.is_empty() {
        return Ok(None);
    }
    let members: Vec<i32> = if group.members.is_empty() {
        Vec::new()
    } else {
        tx.query(
            "SELECT id FROM zulip.zerver_userprofile
             WHERE realm_id = $1 AND id = ANY($2::integer[]) FOR SHARE",
            &[&realm, &group.members],
        )
        .await?
        .iter()
        .map(|row| row.try_get(0))
        .collect::<Result<_, _>>()?
    };
    if members.len() != group.members.len() {
        return Ok(None);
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
        return Ok(None);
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
        return Ok(None);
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
    Ok(Some(Prepared {
        id,
        response,
        event,
        recipients,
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
