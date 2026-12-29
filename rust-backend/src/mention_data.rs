#[cfg(any(feature = "http", feature = "python"))]
pub(crate) const GROUP_MEMBERS_SQL: &str = "
    WITH RECURSIVE subgroups(id, root_id) AS (
        SELECT id, id FROM zulip.zerver_usergroup
        WHERE id = ANY(%s::integer[]) AND realm_id = %s
        UNION
        SELECT membership.subgroup_id, parent.root_id
        FROM zulip.zerver_groupgroupmembership AS membership
        JOIN subgroups AS parent ON parent.id = membership.supergroup_id
        JOIN zulip.zerver_namedusergroup AS named_group
          ON named_group.usergroup_ptr_id = membership.subgroup_id
    )
    SELECT subgroup.root_id, membership.user_profile_id
    FROM subgroups AS subgroup
    JOIN zulip.zerver_usergroupmembership AS membership
      ON membership.user_group_id = subgroup.id
    JOIN zulip.zerver_userprofile AS member ON member.id = membership.user_profile_id
    WHERE member.is_active
";

// Use the same history predicates for the single-topic Python adapter
// and the scheduled writer's correlated lookups. Only protected history
// uses the receipt ID to determine the latest visible message.
macro_rules! public_anchor {
    ($realm:literal, $recipient:literal, $topic:literal) => {
        concat!(
            "SELECT id FROM zulip.zerver_message
             WHERE realm_id = ",
            $realm,
            " AND recipient_id = ",
            $recipient,
            " AND is_channel_message AND upper(subject::text) = upper(",
            $topic,
            ")
             ORDER BY id DESC LIMIT 1"
        )
    };
}

macro_rules! protected_anchor {
    ($sender:literal, $recipient:literal, $topic:literal) => {
        concat!(
            "SELECT message.id FROM zulip.zerver_usermessage AS receipt
             JOIN zulip.zerver_message AS message ON message.id = receipt.message_id
             WHERE receipt.user_profile_id = ",
            $sender,
            " AND message.recipient_id = ",
            $recipient,
            " AND message.is_channel_message AND upper(message.subject::text) = upper(",
            $topic,
            ")
             ORDER BY receipt.id DESC LIMIT 1"
        )
    };
}

#[cfg(feature = "python")]
pub(crate) const PUBLIC_TOPIC_ANCHOR_SQL: &str = public_anchor!("%s", "%s", "%s");
#[cfg(feature = "python")]
pub(crate) const PROTECTED_TOPIC_ANCHOR_SQL: &str = protected_anchor!("%s", "%s", "%s");

#[cfg(feature = "http")]
pub(crate) const TOPIC_ANCHORS_SQL: &str = concat!(
    "SELECT link.name, link.topic, CASE WHEN link.public_history THEN (",
    public_anchor!("$1", "link.recipient", "link.topic"),
    ") ELSE (",
    protected_anchor!("$2", "link.recipient", "link.topic"),
    ") END AS anchor
     FROM unnest($3::text[], $4::text[], $5::integer[], $6::boolean[])
        AS link(name, topic, recipient, public_history)"
);
