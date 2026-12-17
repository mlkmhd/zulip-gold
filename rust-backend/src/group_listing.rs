//! Data loading for user-group reads. It is not an authorization check.

use std::{collections::HashSet, error::Error, io::ErrorKind};

use serde::{Deserialize, Serialize};
use tokio_postgres::{GenericClient, Row};

use crate::group_membership::group_members;

const GROUPS: &str = "
    SELECT usergroup_ptr_id, name, description, creator_id,
           trunc(extract(epoch FROM date_created))::bigint AS created_timestamp,
           is_system_group, deactivated,
           can_add_members_group_id, can_join_group_id, can_leave_group_id,
           can_manage_group_id, can_mention_group_id, can_remove_members_group_id
      FROM zulip.zerver_namedusergroup
     WHERE realm_id = $1 AND ($2 OR NOT deactivated)
       AND ($3::bigint IS NULL OR usergroup_ptr_id = $3)
     ORDER BY usergroup_ptr_id";

const MEMBERSHIPS: &str = "
    SELECT TRUE AS is_user, m.user_group_id AS group_id, m.user_profile_id::bigint AS member_id
      FROM zulip.zerver_usergroupmembership AS m
      JOIN zulip.zerver_userprofile AS u ON u.id = m.user_profile_id
     WHERE m.user_group_id = ANY($1) AND (u.is_active OR m.user_group_id = $2)
    UNION
    SELECT FALSE AS is_user, g.supergroup_id AS group_id, g.subgroup_id AS member_id
      FROM zulip.zerver_groupgroupmembership AS g
     WHERE g.supergroup_id = ANY($1)";

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DirectMembership {
    pub direct_members: Vec<i64>,
    pub direct_subgroups: Vec<i64>,
}

#[derive(Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub(crate) enum GroupSetting {
    Named(i64),
    Inline(DirectMembership),
}

#[derive(Serialize, Debug)]
pub struct ApiUserGroup {
    id: i64,
    name: String,
    creator_id: Option<i32>,
    date_created: Option<i64>,
    description: String,
    members: Vec<i64>,
    direct_subgroup_ids: Vec<i64>,
    is_system_group: bool,
    can_add_members_group: GroupSetting,
    can_join_group: GroupSetting,
    can_leave_group: GroupSetting,
    can_manage_group: GroupSetting,
    can_mention_group: GroupSetting,
    can_remove_members_group: GroupSetting,
    deactivated: bool,
}

struct SelectedGroup {
    id: i64,
    name: String,
    creator_id: Option<i32>,
    date_created: Option<i64>,
    description: String,
    is_system_group: bool,
    deactivated: bool,
    settings: [i64; 6],
}

impl SelectedGroup {
    fn from_row(row: &Row) -> Result<Self, tokio_postgres::Error> {
        Ok(Self {
            id: row.try_get("usergroup_ptr_id")?,
            name: row.try_get("name")?,
            description: row.try_get("description")?,
            creator_id: row.try_get("creator_id")?,
            date_created: row.try_get("created_timestamp")?,
            is_system_group: row.try_get("is_system_group")?,
            deactivated: row.try_get("deactivated")?,
            settings: [
                row.try_get("can_add_members_group_id")?,
                row.try_get("can_join_group_id")?,
                row.try_get("can_leave_group_id")?,
                row.try_get("can_manage_group_id")?,
                row.try_get("can_mention_group_id")?,
                row.try_get("can_remove_members_group_id")?,
            ],
        })
    }
}

/// Load the data used by Django's list operation for an already-authorized realm.
///
/// Callers must authorize the requester independently before calling this
/// function. The opt-in pilot does so in its post-authentication operation.
pub async fn load_user_group_listing(
    db: &impl GenericClient,
    realm_id: i32,
    include_deactivated: bool,
) -> Result<Vec<ApiUserGroup>, Box<dyn Error + Send + Sync>> {
    let selected = db
        .query(GROUPS, &[&realm_id, &include_deactivated, &None::<i64>])
        .await?
        .iter()
        .map(SelectedGroup::from_row)
        .collect::<Result<Vec<_>, _>>()?;
    if selected.is_empty() {
        return Ok(Vec::new());
    }

    let named_ids = selected.iter().map(|group| group.id).collect();
    project_user_groups(db, selected, named_ids, None).await
}

/// Load the full group payload for a reactivation event in the write transaction.
/// Django includes inactive direct members in this event and only active members
/// in anonymous permission settings.
pub(crate) async fn load_user_group_for_reactivation(
    db: &impl GenericClient,
    realm_id: i32,
    id: i64,
) -> Result<Option<ApiUserGroup>, Box<dyn Error + Send + Sync>> {
    let Some(row) = db
        .query_opt(GROUPS, &[&realm_id, &false, &Some(id)])
        .await?
    else {
        return Ok(None);
    };
    let selected = SelectedGroup::from_row(&row)?;
    if selected.date_created.is_none() {
        return Ok(None);
    }
    let named_ids = db
        .query(
            "SELECT usergroup_ptr_id FROM zulip.zerver_namedusergroup WHERE usergroup_ptr_id = ANY($1)",
            &[&&selected.settings[..]],
        )
        .await?
        .iter()
        .map(|row| row.try_get(0))
        .collect::<Result<_, _>>()?;
    let mut groups = project_user_groups(db, vec![selected], named_ids, Some(id)).await?;
    Ok(groups.pop())
}

async fn project_user_groups(
    db: &impl GenericClient,
    selected: Vec<SelectedGroup>,
    named_ids: HashSet<i64>,
    all_members_group: Option<i64>,
) -> Result<Vec<ApiUserGroup>, Box<dyn Error + Send + Sync>> {
    let membership_ids: Vec<_> = selected
        .iter()
        .map(|group| group.id)
        .chain(selected.iter().flat_map(|group| group.settings))
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let mut rows = Vec::new();
    for row in db
        .query(MEMBERSHIPS, &[&membership_ids, &all_members_group])
        .await?
    {
        rows.push((
            row.try_get("is_user")?,
            row.try_get("group_id")?,
            row.try_get("member_id")?,
        ));
    }
    let memberships = group_members(&membership_ids, rows).ok_or_else(|| {
        std::io::Error::new(
            ErrorKind::InvalidData,
            "unexpected user group membership row",
        )
    })?;
    let setting = |id| {
        if named_ids.contains(&id) {
            GroupSetting::Named(id)
        } else {
            let members = &memberships[&id];
            GroupSetting::Inline(DirectMembership {
                direct_members: members.users.clone(),
                direct_subgroups: members.subgroups.clone(),
            })
        }
    };

    Ok(selected
        .into_iter()
        .map(|group| {
            let members = &memberships[&group.id];
            let [add, join, leave, manage, mention, remove] = group.settings;
            ApiUserGroup {
                id: group.id,
                name: group.name,
                creator_id: group.creator_id,
                date_created: group.date_created,
                description: group.description,
                members: members.users.clone(),
                direct_subgroup_ids: members.subgroups.clone(),
                is_system_group: group.is_system_group,
                can_add_members_group: setting(add),
                can_join_group: setting(join),
                can_leave_group: setting(leave),
                can_manage_group: setting(manage),
                can_mention_group: setting(mention),
                can_remove_members_group: setting(remove),
                deactivated: group.deactivated,
            }
        })
        .collect())
}
