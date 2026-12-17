use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use tokio_postgres::{Error, Transaction};

use crate::send_permissions::RECURSIVE_GROUP_IDS_SQL;

use super::{database::postgres_sql, realm_write::RealmWrite};

pub(super) const PATH: &str = "/api/v1/user_groups/{id}/deactivate";
pub(super) const SESSION_PATH: &str = "/json/user_groups/{id}/deactivate";
const DEACTIVATED_AUDIT_EVENT: i16 = 723;

pub(super) struct Prepared<'a> {
    pub transaction: Transaction<'a>,
    pub recipients: Vec<i32>,
    pub events: [Value; 2],
}

impl<'a> Prepared<'a> {
    pub async fn prepare(
        transaction: Transaction<'a>,
        actor: i32,
        realm: i32,
        id: i64,
    ) -> Result<Option<Self>, Error> {
        let write = RealmWrite::lock(transaction, actor, realm).await?;
        if !write.has_actor() {
            return Ok(None);
        }
        let tx = &write.transaction;
        let Some(row) = tx.query_opt(
            "SELECT g.can_manage_group_id, r.can_manage_all_groups_id
             FROM zulip.zerver_namedusergroup AS g
             JOIN zulip.zerver_usergroup AS base ON base.id=g.usergroup_ptr_id AND base.realm_id=g.realm_id
             JOIN zulip.zerver_realm AS r ON r.id=g.realm_id
             JOIN zulip.zerver_userprofile AS u ON u.realm_id=r.id AND u.id=$3 AND u.role<>600
             WHERE g.usergroup_ptr_id=$1 AND g.realm_id=$2 AND NOT g.is_system_group AND NOT g.deactivated
             FOR UPDATE OF g, base",
            &[&id, &realm, &actor],
        ).await? else {
            return Ok(None);
        };
        let permission = [row.try_get::<_, i64>(0)?, row.try_get(1)?];
        let mut allowed = false;
        for group in tx
            .query(&postgres_sql(RECURSIVE_GROUP_IDS_SQL), &[&actor])
            .await?
        {
            if permission.contains(&group.try_get(0)?) {
                allowed = true;
                break;
            }
        }
        if !allowed
            || tx
                .query_one(IN_USE_SQL, &[&id, &realm])
                .await?
                .try_get::<_, bool>(0)?
        {
            return Ok(None);
        }
        tx.execute(
            "UPDATE zulip.zerver_namedusergroup SET deactivated=true WHERE usergroup_ptr_id=$1",
            &[&id],
        )
        .await?;
        tx.execute(
            "INSERT INTO zulip.zerver_realmauditlog
                (realm_id, acting_user_id, event_type, event_time, extra_data, backfilled, modified_user_group_id)
             VALUES ($1, $2, $3, clock_timestamp(), '{}'::jsonb, false, $4)",
            &[&realm, &actor, &DEACTIVATED_AUDIT_EVENT, &id],
        ).await?;
        let recipients = write.recipients().await?;
        Ok(Some(Self {
            transaction: write.transaction,
            recipients,
            events: [
                json!({"type":"user_group", "op":"update", "group_id":id, "data":{"deactivated":true}}),
                json!({"type":"user_group", "op":"remove", "group_id":id}),
            ],
        }))
    }
}

// Django's deactivation rules also consider groups used through an anonymous setting group.
// A positive result delegates so Django can return the list of affected settings.
const IN_USE_SQL: &str = "
    WITH parent_groups AS (
        SELECT edge.supergroup_id AS id, parent.deactivated
        FROM zulip.zerver_groupgroupmembership AS edge
        LEFT JOIN zulip.zerver_namedusergroup AS parent ON parent.usergroup_ptr_id=edge.supergroup_id
        WHERE edge.subgroup_id=$1
    ), setting_groups AS (
        SELECT $1::bigint AS id
        UNION
        SELECT id FROM parent_groups WHERE deactivated IS NULL
    )
    SELECT EXISTS (SELECT 1 FROM parent_groups WHERE NOT deactivated)
        OR EXISTS (
            SELECT 1 FROM zulip.zerver_stream AS s
            JOIN setting_groups AS g ON g.id IN (
                s.can_add_subscribers_group_id,
                s.can_administer_channel_group_id,
                s.can_create_topic_group_id,
                s.can_delete_any_message_group_id,
                s.can_delete_own_message_group_id,
                s.can_move_messages_out_of_channel_group_id,
                s.can_move_messages_within_channel_group_id,
                s.can_remove_subscribers_group_id,
                s.can_send_message_group_id,
                s.can_subscribe_group_id,
                s.can_resolve_topics_group_id
            )
            WHERE s.realm_id=$2 AND NOT s.deactivated
        )
        OR EXISTS (
            SELECT 1 FROM zulip.zerver_namedusergroup AS n
            JOIN setting_groups AS g ON g.id IN (
                n.can_add_members_group_id,
                n.can_join_group_id,
                n.can_leave_group_id,
                n.can_manage_group_id,
                n.can_mention_group_id,
                n.can_remove_members_group_id
            )
            WHERE n.realm_id=$2 AND NOT n.deactivated
        )
        OR EXISTS (
            SELECT 1 FROM zulip.zerver_realm AS r
            JOIN setting_groups AS g ON g.id IN (
                r.create_multiuse_invite_group_id,
                r.can_access_all_users_group_id,
                r.can_add_subscribers_group_id,
                r.can_add_custom_emoji_group_id,
                r.can_create_bots_group_id,
                r.can_create_groups_id,
                r.can_create_public_channel_group_id,
                r.can_create_private_channel_group_id,
                r.can_create_web_public_channel_group_id,
                r.can_create_write_only_bots_group_id,
                r.can_delete_any_message_group_id,
                r.can_delete_own_message_group_id,
                r.can_invite_users_group_id,
                r.can_manage_all_groups_id,
                r.can_manage_billing_group_id,
                r.can_mention_many_users_group_id,
                r.can_move_messages_between_channels_group_id,
                r.can_move_messages_between_topics_group_id,
                r.can_resolve_topics_group_id,
                r.can_set_delete_message_policy_group_id,
                r.can_set_topics_policy_group_id,
                r.can_summarize_topics_group_id,
                r.direct_message_initiator_group_id,
                r.direct_message_permission_group_id,
                r.workplace_users_group_id
            )
            WHERE r.id=$2
        )
";

pub(super) fn django_fallback(browser: bool) -> Response {
    let location = if browser {
        "@zulip_django_group_deactivate_web"
    } else {
        "@zulip_django_group_deactivate_api"
    };
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", location)],
    )
        .into_response()
}
