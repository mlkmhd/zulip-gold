LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

DO $upgrade$
DECLARE
    reused record;
    new_group_id bigint;
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND substring(name FROM '^[0-9]{4}') BETWEEN '0756' AND '0822'
    ) THEN
        RETURN;
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0751_externalauthid_zerver_user_externalauth_uniq'
    ) THEN
        IF NOT EXISTS (
            SELECT FROM zulip.django_migrations WHERE app = 'zerver'
            AND name = '0750_multiuseinvite_welcome_message_custom_text_and_more'
        ) THEN
            RAISE EXCEPTION 'Missing prerequisite zerver migration 0750_multiuseinvite_welcome_message_custom_text_and_more';
        END IF;
        ALTER TABLE zulip.zerver_externalauthid
            ADD CONSTRAINT zerver_user_externalauth_uniq UNIQUE (user_id, external_auth_method_name);
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0751_externalauthid_zerver_user_externalauth_uniq', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0752_remove_stream_is_in_zephyr_realm'
    ) THEN
        ALTER TABLE zulip.zerver_stream DROP COLUMN is_in_zephyr_realm;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0752_remove_stream_is_in_zephyr_realm', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0753_remove_google_blob_emojiset'
    ) THEN
        UPDATE zulip.zerver_userprofile SET emojiset = 'google' WHERE emojiset = 'google-blob';
        UPDATE zulip.zerver_realmuserdefault SET emojiset = 'google' WHERE emojiset = 'google-blob';
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0753_remove_google_blob_emojiset', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0754_merge_20251014_1855'
    ) THEN
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0754_merge_20251014_1855', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0755_usermessage_zerver_usermessage_message_active_mobile_push_notification_idx'
    ) THEN
        CREATE INDEX zerver_usermessage_message_active_mobile_push_notification_idx
            ON zulip.zerver_usermessage (message_id) WHERE (flags & 4096::bigint) <> 0;
        ANALYZE zulip.zerver_usermessage;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0755_usermessage_zerver_usermessage_message_active_mobile_push_notification_idx', clock_timestamp());
    END IF;

    -- Keep the first use of an anonymous group and copy its direct members
    -- and subgroups to a separate group for each additional permission.
    FOR reused IN
        SELECT ranked.* FROM (
            SELECT stream.id AS stream_id, stream.realm_id, permission.column_name, permission.group_id,
                permission.position, row_number() OVER (
                    PARTITION BY permission.group_id ORDER BY stream.id, permission.position
                ) AS occurrence
            FROM zulip.zerver_stream AS stream
            CROSS JOIN LATERAL (VALUES
                (1, 'can_add_subscribers_group_id', stream.can_add_subscribers_group_id),
                (2, 'can_administer_channel_group_id', stream.can_administer_channel_group_id),
                (3, 'can_delete_any_message_group_id', stream.can_delete_any_message_group_id),
                (4, 'can_delete_own_message_group_id', stream.can_delete_own_message_group_id),
                (5, 'can_move_messages_out_of_channel_group_id', stream.can_move_messages_out_of_channel_group_id),
                (6, 'can_move_messages_within_channel_group_id', stream.can_move_messages_within_channel_group_id),
                (7, 'can_remove_subscribers_group_id', stream.can_remove_subscribers_group_id),
                (8, 'can_resolve_topics_group_id', stream.can_resolve_topics_group_id),
                (9, 'can_send_message_group_id', stream.can_send_message_group_id),
                (10, 'can_subscribe_group_id', stream.can_subscribe_group_id)
            ) AS permission(position, column_name, group_id)
            JOIN zulip.zerver_usergroup AS g ON g.id = permission.group_id AND g.realm_id = stream.realm_id
            LEFT JOIN zulip.zerver_namedusergroup AS named ON named.usergroup_ptr_id = g.id
            WHERE named.usergroup_ptr_id IS NULL
        ) AS ranked
        WHERE ranked.occurrence > 1
        ORDER BY ranked.realm_id, ranked.stream_id, ranked.position
    LOOP
        INSERT INTO zulip.zerver_usergroup (realm_id) VALUES (reused.realm_id) RETURNING id INTO new_group_id;
        INSERT INTO zulip.zerver_usergroupmembership (user_group_id, user_profile_id)
        SELECT new_group_id, user_profile_id FROM zulip.zerver_usergroupmembership
        WHERE user_group_id = reused.group_id ORDER BY user_profile_id;
        INSERT INTO zulip.zerver_groupgroupmembership (supergroup_id, subgroup_id)
        SELECT new_group_id, subgroup_id FROM zulip.zerver_groupgroupmembership
        WHERE supergroup_id = reused.group_id ORDER BY subgroup_id;
        EXECUTE format('UPDATE zulip.zerver_stream SET %I = $1 WHERE id = $2', reused.column_name)
            USING new_group_id, reused.stream_id;
    END LOOP;
    SET CONSTRAINTS ALL IMMEDIATE;
    SET CONSTRAINTS ALL DEFERRED;
    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0756_handle_same_anonymous_group_used_for_multiple_streams', clock_timestamp());
END
$upgrade$;
