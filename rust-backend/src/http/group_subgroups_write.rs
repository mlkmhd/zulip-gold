use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use tokio_postgres::{Error, Transaction, error::SqlState};

use crate::send_permissions::RECURSIVE_GROUP_IDS_SQL;

use super::{
    database::postgres_sql, form::Form, group_membership_write::has_billing_or_metadata_effects,
    realm_write::RealmWrite,
};

pub(super) const PATH: &str = "/api/v1/user_groups/{id}/subgroups";
pub(super) const SESSION_PATH: &str = "/json/user_groups/{id}/subgroups";
pub(super) const FIELDS: &[&str] = &["client", "add", "delete"];

const DESCENDANTS_SQL: &str = "
    WITH RECURSIVE descendants(id) AS (
        SELECT usergroup_ptr_id FROM zulip.zerver_namedusergroup WHERE usergroup_ptr_id=ANY($1) AND realm_id=$2
        UNION
        SELECT edge.subgroup_id FROM zulip.zerver_groupgroupmembership edge
        JOIN descendants AS parent ON parent.id=edge.supergroup_id
        JOIN zulip.zerver_namedusergroup AS child ON child.usergroup_ptr_id=edge.subgroup_id AND child.realm_id=$2
    )
    SELECT id FROM descendants ORDER BY id
";

pub(super) struct Change {
    group: i64,
    subgroups: Vec<i64>,
    add: bool,
}

pub(super) struct Prepared<'a> {
    pub transaction: Transaction<'a>,
    pub event: Value,
    pub recipients: Vec<i32>,
}

impl Change {
    pub fn from_form(group: i64, form: &Form) -> Option<Self> {
        if form.value("method").is_some() {
            return None;
        }
        let add: Vec<i64> = serde_json::from_str(form.value("add").unwrap_or("[]")).ok()?;
        let remove: Vec<i64> = serde_json::from_str(form.value("delete").unwrap_or("[]")).ok()?;
        let (mut subgroups, add) = match (add.is_empty(), remove.is_empty()) {
            (false, true) => (add, true),
            (true, false) => (remove, false),
            _ => return None,
        };
        subgroups.sort_unstable();
        subgroups.dedup();
        Some(Self {
            group,
            subgroups,
            add,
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
        let first = self.descendants(tx, realm).await?;
        if self.add && first.binary_search(&self.group).is_ok() {
            return Ok(None);
        }
        // Lock the affected descendants and parent before modifying the graph. Use a second
        // discovery after locking to catch edges inserted during the first discovery.
        let mut to_lock = first.clone();
        to_lock.push(self.group);
        to_lock.sort_unstable();
        to_lock.dedup();
        let locked = match tx.query(
            "SELECT g.usergroup_ptr_id, g.deactivated FROM zulip.zerver_namedusergroup AS g
             JOIN zulip.zerver_usergroup AS base ON base.id=g.usergroup_ptr_id AND base.realm_id=g.realm_id
             WHERE g.usergroup_ptr_id=ANY($1) AND g.realm_id=$2 ORDER BY g.usergroup_ptr_id
             FOR UPDATE OF g, base NOWAIT",
            &[&to_lock, &realm],
        ).await {
            Ok(rows) => rows,
            Err(error) if error.code() == Some(&SqlState::LOCK_NOT_AVAILABLE) => return Ok(None),
            Err(error) => return Err(error),
        };
        if locked.len() != to_lock.len() {
            return Ok(None);
        }
        let Some(row) = tx.query_opt(
            "SELECT g.can_manage_group_id, g.can_add_members_group_id, r.can_manage_all_groups_id, r.workplace_users_group_id
             FROM zulip.zerver_namedusergroup AS g
             JOIN zulip.zerver_realm AS r ON r.id=g.realm_id
             JOIN zulip.zerver_userprofile AS u ON u.realm_id=r.id AND u.id=$3 AND u.role<>600
             WHERE g.usergroup_ptr_id=$1 AND g.realm_id=$2 AND NOT g.is_system_group",
            &[&self.group, &realm, &actor],
        ).await? else {
            return Ok(None);
        };
        let manage: i64 = row.try_get("can_manage_group_id")?;
        let add: i64 = row.try_get("can_add_members_group_id")?;
        let manage_all: i64 = row.try_get("can_manage_all_groups_id")?;
        let workplace: i64 = row.try_get("workplace_users_group_id")?;
        let mut allowed = false;
        for row in tx
            .query(&postgres_sql(RECURSIVE_GROUP_IDS_SQL), &[&actor])
            .await?
        {
            let id: i64 = row.try_get(0)?;
            if id == manage || id == manage_all || (self.add && id == add) {
                allowed = true;
                break;
            }
        }
        if !allowed {
            return Ok(None);
        }
        let mut active_requested = 0;
        for row in locked {
            let id: i64 = row.try_get(0)?;
            if self.subgroups.binary_search(&id).is_ok() && !row.try_get::<_, bool>(1)? {
                active_requested += 1;
            }
        }
        if active_requested != self.subgroups.len()
            || self.descendants(tx, realm).await? != first
            || has_billing_or_metadata_effects(tx, self.group, workplace, realm).await?
        {
            return Ok(None);
        }
        let existing: i64 = tx.query_one(
            "SELECT count(*) FROM zulip.zerver_groupgroupmembership WHERE supergroup_id=$1 AND subgroup_id=ANY($2)",
            &[&self.group, &self.subgroups],
        ).await?.try_get(0)?;
        if (self.add && existing != 0) || (!self.add && existing != self.subgroups.len() as i64) {
            return Ok(None);
        }
        let (op, parent_audit, child_audit): (_, i16, i16) = if self.add {
            tx.execute(
                "INSERT INTO zulip.zerver_groupgroupmembership (supergroup_id, subgroup_id)
                 SELECT $1, id FROM unnest($2::bigint[]) AS id",
                &[&self.group, &self.subgroups],
            )
            .await?;
            ("add_subgroups", 705, 707)
        } else {
            tx.execute(
                "DELETE FROM zulip.zerver_groupgroupmembership WHERE supergroup_id=$1 AND subgroup_id=ANY($2)",
                &[&self.group, &self.subgroups],
            ).await?;
            ("remove_subgroups", 706, 708)
        };
        tx.execute(
            "WITH time AS (SELECT clock_timestamp() AS ts)
             INSERT INTO zulip.zerver_realmauditlog
                 (realm_id, acting_user_id, event_type, event_time, extra_data, backfilled, modified_user_group_id)
             SELECT $1::integer, $2::integer, $3::smallint, ts, jsonb_build_object('subgroup_ids', $5::bigint[]), false, $4::bigint FROM time
             UNION ALL
             SELECT $1::integer, $2::integer, $6::smallint, ts, jsonb_build_object('supergroup_ids', ARRAY[$4::bigint]), false, id
             FROM time CROSS JOIN unnest($5::bigint[]) AS id",
            &[&realm, &actor, &parent_audit, &self.group, &self.subgroups, &child_audit],
        ).await?;
        let recipients = write.recipients().await?;
        let event = json!({"type":"user_group", "op":op, "group_id":self.group, "direct_subgroup_ids":self.subgroups});
        Ok(Some(Prepared {
            transaction: write.transaction,
            event,
            recipients,
        }))
    }

    async fn descendants(&self, tx: &Transaction<'_>, realm: i32) -> Result<Vec<i64>, Error> {
        tx.query(DESCENDANTS_SQL, &[&self.subgroups, &realm])
            .await?
            .iter()
            .map(|row| row.try_get(0))
            .collect()
    }
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let location = if browser {
        "@zulip_django_group_subgroups_web"
    } else {
        "@zulip_django_group_subgroups_api"
    };
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", location)],
    )
        .into_response()
}
