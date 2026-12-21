use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use tokio_postgres::{Error, Transaction};

use crate::send_permissions::RECURSIVE_GROUP_IDS_SQL;

use super::{database::postgres_sql, form::Form};

pub(super) const PATH: &str = "/api/v1/user_groups/{id}/members";
pub(super) const SESSION_PATH: &str = "/json/user_groups/{id}/members";
pub(super) const FIELDS: &[&str] = &[
    "client",
    "add",
    "delete",
    "add_subgroups",
    "delete_subgroups",
];

pub(super) struct Change {
    group: i64,
    requested: Vec<i32>,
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
        for field in ["add_subgroups", "delete_subgroups"] {
            if let Some(raw) = form.value(field) {
                let selected: Vec<i64> = serde_json::from_str(raw).ok()?;
                if !selected.is_empty() {
                    return None;
                }
            }
        }
        let add: Vec<i32> = serde_json::from_str(form.value("add").unwrap_or("[]")).ok()?;
        let remove: Vec<i32> = serde_json::from_str(form.value("delete").unwrap_or("[]")).ok()?;
        match (add.is_empty(), remove.is_empty()) {
            (false, true) => Some(Self {
                group,
                requested: add,
                add: true,
            }),
            (true, false) => Some(Self {
                group,
                requested: remove,
                add: false,
            }),
            _ => None,
        }
    }

    pub async fn prepare<'a>(
        &self,
        transaction: Transaction<'a>,
        actor: i32,
        realm: i32,
    ) -> Result<Option<Prepared<'a>>, Error> {
        let Some(row) = transaction.query_opt(
            "SELECT g.can_manage_group_id, r.can_manage_all_groups_id, r.workplace_users_group_id,
                    g.can_join_group_id, g.can_leave_group_id,
                    g.can_add_members_group_id, g.can_remove_members_group_id
             FROM zulip.zerver_namedusergroup AS g
             JOIN zulip.zerver_usergroup AS base ON base.id = g.usergroup_ptr_id AND base.realm_id = g.realm_id
             JOIN zulip.zerver_realm AS r ON r.id = g.realm_id
             JOIN zulip.zerver_userprofile AS u ON u.realm_id = r.id
             WHERE g.usergroup_ptr_id = $1 AND g.realm_id = $2 AND u.id = $3 AND u.is_active
               AND u.role != 600 AND NOT r.deactivated AND NOT g.is_system_group
             FOR UPDATE OF g, base",
            &[&self.group, &realm, &actor],
        ).await? else {
            return Ok(None);
        };
        let any_member_permission = if self.add {
            "can_add_members_group_id"
        } else {
            "can_remove_members_group_id"
        };
        let mut allowed_groups: Vec<i64> = vec![
            row.try_get("can_manage_group_id")?,
            row.try_get("can_manage_all_groups_id")?,
            row.try_get(any_member_permission)?,
        ];
        if self.requested == [actor] {
            allowed_groups.push(row.try_get(if self.add {
                "can_join_group_id"
            } else {
                "can_leave_group_id"
            })?);
        }
        let groups = transaction
            .query(&postgres_sql(RECURSIVE_GROUP_IDS_SQL), &[&actor])
            .await?;
        let mut permitted = false;
        for group in groups {
            if allowed_groups.contains(&group.try_get(0)?) {
                permitted = true;
                break;
            }
        }
        if !permitted {
            return Ok(None);
        }
        let workplace: i64 = row.try_get("workplace_users_group_id")?;
        let other_effects =
            has_billing_or_metadata_effects(&transaction, self.group, workplace, realm).await?;
        if other_effects {
            return Ok(None);
        }
        let mut ids = self.requested.clone();
        ids.sort_unstable();
        ids.dedup();
        // Django sends a private message to other human users whose membership changes.
        let eligible: Vec<i32> = transaction
            .query(
                "SELECT u.id FROM zulip.zerver_userprofile u
             WHERE u.id = ANY($1) AND u.realm_id = $2 AND u.is_active AND (u.id = $3 OR u.is_bot)
               AND (EXISTS (SELECT 1 FROM zulip.zerver_usergroupmembership m
                            WHERE m.user_group_id = $4 AND m.user_profile_id = u.id)) <> $5
             ORDER BY u.id",
                &[&ids, &realm, &actor, &self.group, &self.add],
            )
            .await?
            .iter()
            .map(|row| row.try_get(0))
            .collect::<Result<_, Error>>()?;
        if eligible != ids {
            return Ok(None);
        }
        let event =
            change_direct_members(&transaction, realm, self.group, Some(actor), &ids, self.add)
                .await?;
        let recipients = transaction.query(
            "SELECT id FROM zulip.zerver_userprofile WHERE realm_id=$1 AND is_active ORDER BY id",
            &[&realm],
        ).await?.iter().map(|row| row.try_get(0)).collect::<Result<_, Error>>()?;
        Ok(Some(Prepared {
            transaction,
            event,
            recipients,
        }))
    }
}

pub(super) async fn change_direct_members(
    transaction: &Transaction<'_>,
    realm: i32,
    group: i64,
    actor: Option<i32>,
    ids: &[i32],
    add: bool,
) -> Result<Value, Error> {
    let (op, event_type): (_, i16) = if add {
        transaction
            .execute(
                "INSERT INTO zulip.zerver_usergroupmembership(user_group_id, user_profile_id)
             SELECT $1, id FROM unnest($2::integer[]) AS id",
                &[&group, &ids],
            )
            .await?;
        ("add_members", 703)
    } else {
        transaction.execute(
            "DELETE FROM zulip.zerver_usergroupmembership WHERE user_group_id=$1 AND user_profile_id=ANY($2)",
            &[&group, &ids],
        ).await?;
        ("remove_members", 704)
    };
    transaction.execute(
        "WITH event_time AS (SELECT clock_timestamp() AS ts)
         INSERT INTO zulip.zerver_realmauditlog
           (realm_id, acting_user_id, event_type, event_time, extra_data, backfilled, modified_user_group_id, modified_user_id)
         SELECT $1, $2, $3, ts, '{}'::jsonb, false, $4, id FROM event_time CROSS JOIN unnest($5::integer[]) AS id",
        &[&realm, &actor, &event_type, &group, &ids],
    ).await?;
    Ok(json!({"type":"user_group", "op":op, "group_id":group, "user_ids":ids}))
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let location = if browser {
        "@zulip_django_group_membership_web"
    } else {
        "@zulip_django_group_membership_api"
    };
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", location)],
    )
        .into_response()
}

pub(super) async fn has_billing_or_metadata_effects(
    tx: &Transaction<'_>,
    group: i64,
    workplace: i64,
    realm: i32,
) -> Result<bool, Error> {
    tx.query_one(
        "WITH RECURSIVE supergroups(id) AS (
                 SELECT $1::bigint
                 UNION
                 SELECT edge.supergroup_id FROM zulip.zerver_groupgroupmembership AS edge
                 JOIN supergroups ON supergroups.id = edge.subgroup_id
             )
             SELECT EXISTS(SELECT 1 FROM supergroups WHERE id=$2)
                 OR EXISTS(SELECT 1 FROM zulip.zerver_stream AS s
                           JOIN supergroups AS g ON g.id IN (s.can_add_subscribers_group_id,
                               s.can_administer_channel_group_id, s.can_subscribe_group_id)
                           WHERE s.realm_id=$3)",
        &[&group, &workplace, &realm],
    )
    .await?
    .try_get(0)
}
