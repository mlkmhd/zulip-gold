-- Workplace groups were introduced between the two cleanup migrations.
CREATE PROCEDURE pg_temp.zulip_delete_unused_anonymous_groups(include_workplace boolean)
LANGUAGE plpgsql AS $delete_groups$
BEGIN
    CREATE TEMPORARY TABLE zulip_unused_groups ON COMMIT DROP AS
    WITH used(realm_id, group_id) AS (
        SELECT realm_id, group_id
        FROM zulip.zerver_stream
        CROSS JOIN LATERAL (VALUES
            (can_add_subscribers_group_id), (can_administer_channel_group_id),
            (can_create_topic_group_id), (can_delete_any_message_group_id),
            (can_delete_own_message_group_id), (can_move_messages_out_of_channel_group_id),
            (can_move_messages_within_channel_group_id), (can_remove_subscribers_group_id),
            (can_send_message_group_id), (can_subscribe_group_id), (can_resolve_topics_group_id)
        ) AS channel_settings(group_id)
        UNION ALL
        SELECT realm_id, group_id
        FROM zulip.zerver_namedusergroup
        CROSS JOIN LATERAL (VALUES
            (can_add_members_group_id), (can_join_group_id), (can_leave_group_id),
            (can_manage_group_id), (can_mention_group_id), (can_remove_members_group_id)
        ) AS group_settings(group_id)
        UNION ALL
        SELECT id, group_id
        FROM zulip.zerver_realm
        CROSS JOIN LATERAL (VALUES
            (create_multiuse_invite_group_id), (can_access_all_users_group_id),
            (can_add_subscribers_group_id), (can_add_custom_emoji_group_id),
            (can_create_bots_group_id), (can_create_groups_id),
            (can_create_public_channel_group_id), (can_create_private_channel_group_id),
            (can_create_web_public_channel_group_id), (can_create_write_only_bots_group_id),
            (can_delete_any_message_group_id), (can_delete_own_message_group_id),
            (can_invite_users_group_id), (can_manage_all_groups_id),
            (can_manage_billing_group_id), (can_mention_many_users_group_id),
            (can_move_messages_between_channels_group_id), (can_move_messages_between_topics_group_id),
            (can_resolve_topics_group_id), (can_set_delete_message_policy_group_id),
            (can_set_topics_policy_group_id), (can_summarize_topics_group_id),
            (direct_message_initiator_group_id), (direct_message_permission_group_id)
        ) AS realm_settings(group_id)
    )
    SELECT g.id FROM zulip.zerver_usergroup AS g
    WHERE NOT EXISTS (
        SELECT FROM zulip.zerver_namedusergroup WHERE usergroup_ptr_id = g.id
    ) AND NOT EXISTS (
        SELECT FROM used WHERE used.realm_id = g.realm_id AND used.group_id = g.id
    );
    IF include_workplace THEN
        DELETE FROM pg_temp.zulip_unused_groups AS unused
        USING zulip.zerver_usergroup AS g, zulip.zerver_realm AS realm
        WHERE unused.id = g.id AND g.realm_id = realm.id AND g.id = realm.workplace_users_group_id;
    END IF;

    DELETE FROM zulip.zerver_usergroupmembership AS membership
    USING pg_temp.zulip_unused_groups AS unused WHERE membership.user_group_id = unused.id;
    DELETE FROM zulip.zerver_groupgroupmembership AS membership
    USING pg_temp.zulip_unused_groups AS unused WHERE membership.supergroup_id = unused.id;
    DELETE FROM zulip.zerver_usergroup AS g
    USING pg_temp.zulip_unused_groups AS unused WHERE g.id = unused.id;
    DROP TABLE pg_temp.zulip_unused_groups;
END
$delete_groups$;
