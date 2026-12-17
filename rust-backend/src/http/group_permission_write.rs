use serde::Deserialize;
use serde_json::{Value, json};
use tokio_postgres::{Error, Transaction, error::SqlState};

use crate::group_listing::{DirectMembership, GroupSetting};

pub(super) const SETTINGS: &[&str] = &[
    "can_add_members_group",
    "can_join_group",
    "can_leave_group",
    "can_manage_group",
    "can_mention_group",
    "can_remove_members_group",
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Change {
    new: GroupSetting,
    old: Option<GroupSetting>,
}

fn normalize(value: &GroupSetting, nobody: i64) -> GroupSetting {
    match value {
        GroupSetting::Named(id) => GroupSetting::Named(*id),
        GroupSetting::Inline(members) if members.direct_members.is_empty() => {
            match members.direct_subgroups.as_slice() {
                [] => GroupSetting::Named(nobody),
                [single] => GroupSetting::Named(*single),
                _ => GroupSetting::Inline(sorted_members(members)),
            }
        }
        GroupSetting::Inline(members) => GroupSetting::Inline(sorted_members(members)),
    }
}

fn sorted_members(members: &DirectMembership) -> DirectMembership {
    let mut members = members.clone();
    members.direct_members.sort_unstable();
    members.direct_members.dedup();
    members.direct_subgroups.sort_unstable();
    members.direct_subgroups.dedup();
    members
}

pub(super) async fn apply(
    tx: &Transaction<'_>,
    group: i64,
    realm: i32,
    actor: i32,
    changes: &[(&str, Change)],
    events: &mut Vec<Value>,
) -> Result<bool, Error> {
    if changes.is_empty() {
        return Ok(true);
    }
    let Some(row) = tx
        .query_opt(
            "WITH RECURSIVE ancestors(id) AS (
              SELECT $1::bigint
              UNION
              SELECT m.supergroup_id FROM zulip.zerver_groupgroupmembership m
              JOIN ancestors ON ancestors.id=m.subgroup_id
          )
          SELECT g.usergroup_ptr_id, g.can_add_members_group_id, g.can_join_group_id,
                 g.can_leave_group_id, g.can_manage_group_id, g.can_mention_group_id,
                 g.can_remove_members_group_id, nobody.usergroup_ptr_id,
                 EXISTS(SELECT 1 FROM ancestors WHERE id=r.workplace_users_group_id)
          FROM zulip.zerver_namedusergroup g
          JOIN zulip.zerver_realm r ON r.id=g.realm_id
          JOIN zulip.zerver_namedusergroup nobody
               ON nobody.realm_id=r.id AND nobody.is_system_group AND nobody.name='role:nobody'
          WHERE g.usergroup_ptr_id=$1 AND g.realm_id=$2",
            &[&group, &realm],
        )
        .await?
    else {
        return Ok(false);
    };
    let nobody: i64 = row.try_get(7)?;
    let workplace: bool = row.try_get(8)?;
    for (field, change) in changes {
        // The column name comes from the fixed SETTINGS list.
        let column = format!("{field}_id");
        let current_id: i64 = row.try_get(column.as_str())?;
        let current = load_setting(tx, current_id).await?;
        let new = normalize(&change.new, nobody);
        if change
            .old
            .as_ref()
            .is_some_and(|old| normalize(old, nobody) != current)
        {
            return Ok(false);
        }
        if new == current {
            continue;
        }
        let check_workplace = workplace && *field != "can_mention_group";
        let new_id = match &new {
            GroupSetting::Named(id) => {
                let Some(row) = tx.query_opt(
                    "SELECT name, is_system_group FROM zulip.zerver_namedusergroup
                     WHERE usergroup_ptr_id=$1 AND realm_id=$2 AND NOT deactivated FOR NO KEY UPDATE NOWAIT",
                    &[id, &realm],
                ).await? else {
                    return Ok(false);
                };
                let name: &str = row.try_get(0)?;
                let system: bool = row.try_get(1)?;
                if name == "role:internet"
                    || (name == "role:everyone"
                        && !matches!(*field, "can_leave_group" | "can_mention_group"))
                    || (check_workplace
                        && !(system
                            && matches!(
                                name,
                                "role:nobody" | "role:owners" | "role:administrators"
                            )))
                {
                    return Ok(false);
                }
                *id
            }
            GroupSetting::Inline(members) => {
                if check_workplace {
                    return Ok(false);
                }
                let Some(id) =
                    store_inline_setting(tx, realm, current_id, &current, members).await?
                else {
                    return Ok(false);
                };
                id
            }
        };
        if current_id != new_id {
            tx.execute(
                &format!(
                    "UPDATE zulip.zerver_namedusergroup SET {column}=$1 WHERE usergroup_ptr_id=$2"
                ),
                &[&new_id, &group],
            )
            .await?;
        }
        if matches!(
            (&current, &new),
            (GroupSetting::Inline(_), GroupSetting::Named(_))
        ) {
            tx.execute(
                "DELETE FROM zulip.zerver_usergroupmembership WHERE user_group_id=$1",
                &[&current_id],
            )
            .await?;
            tx.execute(
                "DELETE FROM zulip.zerver_groupgroupmembership WHERE supergroup_id=$1",
                &[&current_id],
            )
            .await?;
            tx.execute(
                "DELETE FROM zulip.zerver_usergroup WHERE id=$1",
                &[&current_id],
            )
            .await?;
            // Anonymous permission groups normally have one owner. Delegate legacy
            // references that Django's deletion collector handles differently.
            match tx.batch_execute("SET CONSTRAINTS ALL IMMEDIATE").await {
                Err(error) if error.code() == Some(&SqlState::FOREIGN_KEY_VIOLATION) => {
                    return Ok(false);
                }
                result => result?,
            }
        }
        let audit = json!({"1":current, "2":new, "property":field});
        tx.execute(
            "INSERT INTO zulip.zerver_realmauditlog
                (realm_id, acting_user_id, event_type, event_time, extra_data, backfilled, modified_user_group_id)
             VALUES ($1, $2, 722, clock_timestamp(), CAST($3 AS text)::jsonb, false, $4)",
            &[&realm, &actor, &audit.to_string(), &group],
        ).await?;
        events.push(
            json!({"type":"user_group", "op":"update", "group_id":group, "data":{(*field):new}}),
        );
    }
    Ok(true)
}

async fn load_setting(tx: &Transaction<'_>, id: i64) -> Result<GroupSetting, Error> {
    let row = tx
        .query_one(
            "SELECT EXISTS(SELECT 1 FROM zulip.zerver_namedusergroup WHERE usergroup_ptr_id=$1),
                ARRAY(SELECT u.id::bigint FROM zulip.zerver_usergroupmembership m
                      JOIN zulip.zerver_userprofile u ON u.id=m.user_profile_id AND u.is_active
                      WHERE m.user_group_id=$1 ORDER BY u.id),
                ARRAY(SELECT subgroup_id FROM zulip.zerver_groupgroupmembership
                      WHERE supergroup_id=$1 ORDER BY subgroup_id)",
            &[&id],
        )
        .await?;
    if row.try_get(0)? {
        return Ok(GroupSetting::Named(id));
    }
    Ok(GroupSetting::Inline(DirectMembership {
        direct_members: row.try_get(1)?,
        direct_subgroups: row.try_get(2)?,
    }))
}

async fn store_inline_setting(
    tx: &Transaction<'_>,
    realm: i32,
    current_id: i64,
    current: &GroupSetting,
    members: &DirectMembership,
) -> Result<Option<i64>, Error> {
    let Ok(users) = members
        .direct_members
        .iter()
        .copied()
        .map(i32::try_from)
        .collect::<Result<Vec<_>, _>>()
    else {
        return Ok(None);
    };
    let count: i64 = tx.query_one(
        "SELECT count(*) FROM zulip.zerver_userprofile WHERE id=ANY($1) AND realm_id=$2 AND is_active",
        &[&users, &realm],
    ).await?.try_get(0)?;
    if count != users.len() as i64 {
        return Ok(None);
    }
    let groups = tx
        .query(
            "SELECT usergroup_ptr_id FROM zulip.zerver_namedusergroup
         WHERE usergroup_ptr_id=ANY($1) AND realm_id=$2 AND NOT deactivated
         ORDER BY usergroup_ptr_id FOR NO KEY UPDATE NOWAIT",
            &[&members.direct_subgroups, &realm],
        )
        .await?;
    if groups.len() != members.direct_subgroups.len() {
        return Ok(None);
    }
    let id = match current {
        GroupSetting::Named(_) => tx
            .query_one(
                "INSERT INTO zulip.zerver_usergroup (realm_id) VALUES ($1) RETURNING id",
                &[&realm],
            )
            .await?
            .try_get(0)?,
        GroupSetting::Inline(_) => current_id,
    };
    tx.execute(
        "DELETE FROM zulip.zerver_usergroupmembership WHERE user_group_id=$1 AND NOT user_profile_id=ANY($2)",
        &[&id, &users],
    ).await?;
    tx.execute(
        "INSERT INTO zulip.zerver_usergroupmembership (user_group_id,user_profile_id)
         SELECT $1::bigint, uid FROM unnest($2::integer[]) AS uid ON CONFLICT DO NOTHING",
        &[&id, &users],
    )
    .await?;
    tx.execute(
        "DELETE FROM zulip.zerver_groupgroupmembership WHERE supergroup_id=$1 AND NOT subgroup_id=ANY($2)",
        &[&id, &members.direct_subgroups],
    ).await?;
    tx.execute(
        "INSERT INTO zulip.zerver_groupgroupmembership (supergroup_id,subgroup_id)
         SELECT $1::bigint, gid FROM unnest($2::bigint[]) AS gid ON CONFLICT DO NOTHING",
        &[&id, &members.direct_subgroups],
    )
    .await?;
    Ok(Some(id))
}
