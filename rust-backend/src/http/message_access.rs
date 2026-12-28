use std::sync::LazyLock;

use tokio_postgres::{Client, Error, Transaction};

// SQL follows message.has_message_access for reads. The arguments are the
// authenticated user ID, realm ID and message ID. A direct message requires
// a receipt. Public history is available to non-guests. Restricted history
// requires current content access and the original UserMessage row.
// Recipient.STREAM = 2 and UserProfile.ROLE_GUEST = 600.
macro_rules! visible_message_query {
    ($ids:literal) => {
        concat!(
            "
    WITH RECURSIVE actor AS (
        SELECT id, realm_id, role FROM zulip.zerver_userprofile
        WHERE id = $1 AND realm_id = $2 AND is_active
    ), member_groups(id) AS (
        SELECT m.user_group_id FROM zulip.zerver_usergroupmembership AS m
        JOIN actor ON actor.id = m.user_profile_id WHERE actor.role <> 600
        UNION
        SELECT m.supergroup_id FROM zulip.zerver_groupgroupmembership AS m
        JOIN member_groups AS g ON g.id = m.subgroup_id
    ), visible AS (
        SELECT m.id, m.sender_id, r.enable_read_receipts, actor.id AS viewer_id
        FROM zulip.zerver_message AS m
        JOIN zulip.zerver_recipient AS recipient ON recipient.id = m.recipient_id
        CROSS JOIN actor
        JOIN zulip.zerver_realm AS r ON r.id = actor.realm_id
        LEFT JOIN zulip.zerver_stream AS s
            ON recipient.type = 2 AND s.id = recipient.type_id
        CROSS JOIN LATERAL (
            SELECT EXISTS (
                SELECT 1 FROM zulip.zerver_usermessage AS own
                WHERE own.message_id = m.id AND own.user_profile_id = actor.id
            ) AS has_receipt
        ) AS own
        WHERE ",
            $ids,
            " AND CASE WHEN recipient.type <> 2 THEN own.has_receipt
          ELSE s.realm_id = actor.realm_id AND (
            (NOT s.invite_only AND actor.role <> 600) OR (
              (s.history_public_to_subscribers OR own.has_receipt)
              AND (EXISTS (
                SELECT 1 FROM zulip.zerver_subscription AS sub
                WHERE sub.user_profile_id = actor.id
                  AND sub.recipient_id = s.recipient_id AND sub.active
              ) OR EXISTS (
                SELECT 1 FROM member_groups AS g
                WHERE g.id IN (s.can_subscribe_group_id, s.can_add_subscribers_group_id)
              ))
            )
          ) END
    )
"
        )
    };
}

pub(super) const VISIBLE_MESSAGE: &str = visible_message_query!("m.id = $3::bigint");
pub(super) const VISIBLE_MESSAGES: &str = visible_message_query!("m.id = ANY($3::integer[])");

pub(super) async fn is_visible(
    database: &Client,
    user: i32,
    realm: i32,
    message: i64,
) -> Result<bool, Error> {
    static SQL: LazyLock<String> =
        LazyLock::new(|| format!("{VISIBLE_MESSAGE}SELECT id FROM visible"));
    Ok(database
        .query_opt(SQL.as_str(), &[&user, &realm, &message])
        .await?
        .is_some())
}

pub(super) async fn message_viewers(
    tx: &Transaction<'_>,
    messages: &[i32],
    recipient: i32,
    channel: bool,
) -> Result<Vec<i32>, Error> {
    query_viewers(tx, messages, recipient, channel, false).await
}

pub(super) async fn message_edit_viewers(
    tx: &Transaction<'_>,
    message: i32,
    recipient: i32,
) -> Result<Vec<i32>, Error> {
    query_viewers(tx, &[message], recipient, true, true).await
}

async fn query_viewers(
    tx: &Transaction<'_>,
    messages: &[i32],
    recipient: i32,
    channel: bool,
    include_idle_receipts: bool,
) -> Result<Vec<i32>, Error> {
    tx.query(
        "WITH received AS (
                SELECT own.user_profile_id AS id, viewer.role FROM zulip.zerver_usermessage AS own
                JOIN zulip.zerver_userprofile AS viewer ON viewer.id = own.user_profile_id
                WHERE own.message_id = ANY($1) AND ($4 OR NOT viewer.long_term_idle)
             ), channel AS (
                SELECT invite_only, history_public_to_subscribers FROM zulip.zerver_stream
                WHERE $3 AND recipient_id = $2
             )
             SELECT id FROM received WHERE NOT $3
             UNION
             SELECT sub.user_profile_id FROM zulip.zerver_subscription AS sub
             JOIN zulip.zerver_userprofile AS viewer ON viewer.id = sub.user_profile_id
             CROSS JOIN channel
             WHERE sub.recipient_id = $2 AND sub.active AND sub.is_user_active
               AND (NOT viewer.long_term_idle OR ($4 AND viewer.id IN (SELECT id FROM received)))
               AND (channel.history_public_to_subscribers OR viewer.id IN (SELECT id FROM received))
             UNION
             SELECT id FROM received CROSS JOIN channel
             WHERE channel.history_public_to_subscribers AND NOT channel.invite_only AND role <> 600
             ORDER BY 1",
        &[&messages, &recipient, &channel, &include_idle_receipts],
    )
    .await?
    .iter()
    .map(|row| row.try_get(0))
    .collect()
}
