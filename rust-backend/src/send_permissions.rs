pub(crate) const RECURSIVE_GROUP_IDS_SQL: &str = "
    WITH RECURSIVE member_groups(id) AS (
        SELECT m.user_group_id FROM zulip.zerver_usergroupmembership AS m
        WHERE m.user_profile_id = %s
        UNION
        SELECT m.supergroup_id FROM zulip.zerver_groupgroupmembership AS m
        JOIN member_groups AS g ON g.id = m.subgroup_id
    )
    SELECT id FROM member_groups
";

pub(crate) const HAS_ACTIVE_MEMBER_SQL: &str = "
    WITH RECURSIVE subgroups(id) AS (
        SELECT id FROM zulip.zerver_usergroup WHERE id = %s
        UNION
        SELECT m.subgroup_id FROM zulip.zerver_groupgroupmembership AS m
        JOIN subgroups AS g ON g.id = m.supergroup_id
        JOIN zulip.zerver_namedusergroup AS n ON n.usergroup_ptr_id = m.subgroup_id
    )
    SELECT EXISTS (
        SELECT 1 FROM zulip.zerver_usergroupmembership AS m
        JOIN subgroups AS g ON g.id = m.user_group_id
        JOIN zulip.zerver_userprofile AS u ON u.id = m.user_profile_id
        WHERE u.id = ANY(%s::integer[]) AND u.is_active
    )
";

pub(crate) const CHANNEL_TOPIC_EXISTS_SQL: &str = "
    SELECT EXISTS (
        SELECT 1 FROM zulip.zerver_message
        WHERE realm_id = %s AND recipient_id = %s AND is_channel_message
          AND upper(subject::text) = upper(%s)
    )
";

pub(crate) const CHANNEL_HAS_ACTIVE_SUBSCRIBERS_SQL: &str = "
    SELECT EXISTS (
        SELECT 1 FROM zulip.zerver_subscription AS s
        JOIN zulip.zerver_recipient AS r ON r.id = s.recipient_id
        WHERE r.type_id = %s AND r.type = %s AND s.active AND s.is_user_active
    )
";

pub(crate) const CONVERSATION_EXISTS_SQL: &str = "
    SELECT EXISTS (
        SELECT 1 FROM zulip.zerver_message WHERE realm_id = %s AND recipient_id = %s
    )
";

macro_rules! inaccessible_recipients {
    () => {
        "SELECT u.id FROM zulip.zerver_userprofile AS u
        WHERE u.id = ANY(%s::integer[]) AND NOT u.is_bot AND NOT EXISTS (
            SELECT 1 FROM zulip.zerver_subscription AS target
            JOIN zulip.zerver_subscription AS own USING (recipient_id)
            JOIN zulip.zerver_recipient AS r ON r.id = own.recipient_id
            WHERE target.user_profile_id = u.id AND target.active
              AND own.user_profile_id = %s AND own.active
              AND (r.type = %s OR (r.type = %s AND target.is_user_active))
        )
        "
    };
}

#[cfg(feature = "http")]
pub(crate) const INACCESSIBLE_RECIPIENTS_SQL: &str = inaccessible_recipients!();

#[cfg(feature = "python")]
pub(crate) const HAS_INACCESSIBLE_RECIPIENTS_SQL: &str =
    concat!("SELECT EXISTS (", inaccessible_recipients!(), ")");

#[cfg(feature = "python")]
pub(crate) const CHANNEL_SEND_SUBSCRIPTIONS_SQL: &str = "
    WITH channel_subscriptions AS (
        SELECT subscription.user_profile_id
        FROM zulip.zerver_subscription AS subscription
        JOIN zulip.zerver_recipient AS recipient ON recipient.id = subscription.recipient_id
        WHERE recipient.type_id = %s AND recipient.type = %s
          AND subscription.active AND subscription.user_profile_id IN (%s, %s)
    )
    SELECT EXISTS (SELECT 1 FROM channel_subscriptions WHERE user_profile_id = %s),
           EXISTS (SELECT 1 FROM channel_subscriptions WHERE user_profile_id = %s)
";
