use std::collections::BTreeMap;

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use tokio_postgres::{Error, Transaction};

use crate::send_permissions::RECURSIVE_GROUP_IDS_SQL;

use super::{
    database::postgres_sql, form::Form, group_metadata_write::supported_name,
    realm_write::RealmWrite,
};

pub(super) const PATH: &str = "/api/v1/user_groups/create";
pub(super) const SESSION_PATH: &str = "/json/user_groups/create";
pub(super) const FIELDS: &[&str] = &["client", "name", "description", "members", "subgroups"];

pub(super) struct Change {
    name: String,
    description: String,
    members: Vec<i32>,
}

pub(super) struct Prepared<'a> {
    pub transaction: Transaction<'a>,
    pub id: i64,
    pub event: Value,
    pub recipients: Vec<i32>,
}

impl Change {
    pub fn from_form(form: &Form) -> Option<Self> {
        if [
            "method",
            "can_add_members_group",
            "can_join_group",
            "can_leave_group",
            "can_manage_group",
            "can_mention_group",
            "can_remove_members_group",
        ]
        .iter()
        .any(|field| form.value(field).is_some())
        {
            return None;
        }
        if let Some(raw) = form.value("subgroups") {
            let subgroups: Vec<i64> = serde_json::from_str(raw).ok()?;
            if !subgroups.is_empty() {
                return None;
            }
        }
        let name = form.value("name")?;
        let description = form.value("description")?;
        if !supported_name(name) || description.contains('\0') {
            return None;
        }
        let mut members: Vec<i32> = serde_json::from_str(form.value("members")?).ok()?;
        members.sort_unstable();
        members.dedup();
        Some(Self {
            name: name.to_owned(),
            description: description.to_owned(),
            members,
        })
    }

    pub async fn prepare<'a>(
        &self,
        transaction: Transaction<'a>,
        actor: i32,
        realm: i32,
    ) -> Result<Option<Prepared<'a>>, Error> {
        let write = RealmWrite::lock(transaction, actor, realm).await?;
        if !write.has_actor() {
            return Ok(None);
        }
        let tx = &write.transaction;
        let Some(row) = tx
            .query_opt(
                "SELECT r.can_create_groups_id FROM zulip.zerver_realm AS r
             JOIN zulip.zerver_userprofile AS u ON u.realm_id=r.id AND u.id=$2 AND u.role<>600
             WHERE r.id=$1 AND r.plan_type<>2 AND NOT EXISTS(
                 SELECT 1 FROM zulip.zerver_namedusergroup WHERE realm_id=$1 AND name=$3
             )",
                &[&realm, &actor, &self.name],
            )
            .await?
        else {
            return Ok(None);
        };
        let permission: i64 = row.try_get(0)?;
        let groups = tx
            .query(&postgres_sql(RECURSIVE_GROUP_IDS_SQL), &[&actor])
            .await?;
        let mut allowed = false;
        for row in groups {
            if row.try_get::<_, i64>(0)? == permission {
                allowed = true;
                break;
            }
        }
        if !allowed {
            return Ok(None);
        }
        let recipients = write.recipients().await?;
        if self
            .members
            .iter()
            .any(|member| recipients.binary_search(member).is_err())
        {
            return Ok(None);
        }
        let system_groups: BTreeMap<String, i64> = tx
            .query(
                "SELECT name, usergroup_ptr_id FROM zulip.zerver_namedusergroup
             WHERE realm_id=$1 AND is_system_group AND name IN ('role:nobody', 'role:everyone')",
                &[&realm],
            )
            .await?
            .iter()
            .map(|row| Ok((row.try_get(0)?, row.try_get(1)?)))
            .collect::<Result<_, Error>>()?;
        let (Some(nobody), Some(everyone)) = (
            system_groups.get("role:nobody"),
            system_groups.get("role:everyone"),
        ) else {
            return Ok(None);
        };
        let rows = tx
            .query(
                "INSERT INTO zulip.zerver_usergroup(realm_id) VALUES ($1), ($1), ($1) RETURNING id",
                &[&realm],
            )
            .await?;
        let add: i64 = rows[0].try_get(0)?;
        let manage: i64 = rows[1].try_get(0)?;
        let id: i64 = rows[2].try_get(0)?;
        let Some(row) = tx.query_opt(
            "INSERT INTO zulip.zerver_namedusergroup
                 (usergroup_ptr_id, name, description, is_system_group, realm_id, creator_id, date_created,
                  can_add_members_group_id, can_join_group_id, can_leave_group_id,
                  can_manage_group_id, can_mention_group_id, can_remove_members_group_id)
             VALUES ($1, $2, $3, false, $4, $5, clock_timestamp(), $6, $7, $8, $9, $8, $7)
             ON CONFLICT (realm_id, name) DO NOTHING
             RETURNING trunc(extract(epoch FROM date_created))::bigint",
            &[&id, &self.name, &self.description, &realm, &actor, &add, nobody, everyone, &manage],
        ).await? else {
            return Ok(None);
        };
        let created: i64 = row.try_get(0)?;
        tx.execute(
            "INSERT INTO zulip.zerver_usergroupmembership(user_group_id, user_profile_id)
             SELECT $1::bigint, id FROM unnest($2::integer[]) AS id
             UNION ALL SELECT $3::bigint, $5::integer UNION ALL SELECT $4::bigint, $5::integer",
            &[&id, &self.members, &add, &manage, &actor],
        )
        .await?;
        tx.execute(
            "WITH audit AS (SELECT clock_timestamp() AS ts)
             INSERT INTO zulip.zerver_realmauditlog
                 (realm_id, acting_user_id, event_type, event_time, extra_data, backfilled, modified_user_group_id, modified_user_id)
             SELECT $1::integer, $2::integer, 701, ts, '{}'::jsonb, false, $3::bigint, NULL::integer FROM audit
             UNION ALL
             SELECT $1::integer, $2::integer, 703, ts, '{}'::jsonb, false, $3::bigint, id FROM audit CROSS JOIN unnest($4::integer[]) AS id",
            &[&realm, &actor, &id, &self.members],
        ).await?;
        let creator_group = json!({"direct_members":[actor], "direct_subgroups":[]});
        let event = json!({
            "type":"user_group", "op":"add", "for_reactivation":false,
            "group":{
                "id":id, "name":self.name, "description":self.description, "creator_id":actor,
                "date_created":created, "is_system_group":false, "deactivated":false,
                "members":self.members, "direct_subgroup_ids":[],
                "can_add_members_group":creator_group, "can_join_group":nobody,
                "can_leave_group":everyone, "can_manage_group":creator_group,
                "can_mention_group":everyone, "can_remove_members_group":nobody,
            },
        });
        Ok(Some(Prepared {
            transaction: write.transaction,
            id,
            event,
            recipients,
        }))
    }
}

pub(super) struct ManagedGroup<'a> {
    pub name: &'a str,
    pub description: &'a str,
    pub members: &'a [i32],
    pub nobody: i64,
    pub everyone: i64,
    pub managers: i64,
}

pub(super) async fn create_managed_group(
    tx: &Transaction<'_>,
    realm: i32,
    group: ManagedGroup<'_>,
) -> Result<Option<(i64, Value)>, Error> {
    let id: i64 = tx
        .query_one(
            "INSERT INTO zulip.zerver_usergroup (realm_id) VALUES ($1) RETURNING id",
            &[&realm],
        )
        .await?
        .try_get(0)?;
    let Some(row) = tx.query_opt(
        "INSERT INTO zulip.zerver_namedusergroup
             (usergroup_ptr_id, name, description, is_system_group, realm_id, creator_id, date_created,
              can_add_members_group_id, can_join_group_id, can_leave_group_id,
              can_manage_group_id, can_mention_group_id, can_remove_members_group_id)
         VALUES ($1, $2, $3, false, $4, NULL, clock_timestamp(), $7, $5, $6, $7, $6, $5)
         ON CONFLICT (realm_id, name) DO NOTHING
         RETURNING trunc(extract(epoch FROM date_created))::bigint",
        &[&id, &group.name, &group.description, &realm, &group.nobody, &group.everyone, &group.managers],
    ).await? else {
        return Ok(None);
    };
    let date_created: i64 = row.try_get(0)?;
    if !group.members.is_empty() {
        tx.execute(
            "INSERT INTO zulip.zerver_usergroupmembership (user_group_id, user_profile_id)
             SELECT $1::bigint, id FROM unnest($2::integer[]) AS id",
            &[&id, &group.members],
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
        &[&realm, &id, &group.members],
    )
    .await?;
    let event = json!({
        "type": "user_group", "op": "add", "for_reactivation": false,
        "group": {
            "id": id, "name": group.name, "description": group.description,
            "creator_id": null, "date_created": date_created, "is_system_group": false,
            "deactivated": false, "members": group.members, "direct_subgroup_ids": [],
            "can_add_members_group": group.managers, "can_join_group": group.nobody,
            "can_leave_group": group.everyone, "can_manage_group": group.managers,
            "can_mention_group": group.everyone, "can_remove_members_group": group.nobody,
        },
    });
    Ok(Some((id, event)))
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let location = if browser {
        "@zulip_django_group_create_web"
    } else {
        "@zulip_django_group_create_api"
    };
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", location)],
    )
        .into_response()
}
