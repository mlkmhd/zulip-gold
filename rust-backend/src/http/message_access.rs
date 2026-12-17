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
