-- Serialize the entire upgrade, including the later steps in the same transaction.
LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

DO $upgrade$
DECLARE
    migration record;
    statement text;
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations
        WHERE app = 'zerver' AND name = '0812_delete_inaccessible_user_topics'
    ) THEN
        RETURN;
    END IF;

    FOR migration IN
        SELECT * FROM (VALUES
            ('0803_delete_orphan_recipients_and_huddles',
             '0804_backfill_user_created_audit_logs', ARRAY[$sql$
                WITH missing AS MATERIALIZED (
                    SELECT profile.id, profile.realm_id, profile.date_joined, profile.is_active
                    FROM zulip.zerver_userprofile AS profile
                    WHERE NOT EXISTS (
                        SELECT FROM zulip.zerver_realmauditlog AS audit
                        WHERE audit.realm_id = profile.realm_id
                            AND audit.modified_user_id = profile.id AND audit.event_type = 101
                    )
                ), latest_activation AS (
                    SELECT DISTINCT ON (audit.modified_user_id) audit.modified_user_id, audit.event_type
                    FROM missing
                    JOIN zulip.zerver_realmauditlog AS audit
                        ON audit.realm_id = missing.realm_id AND audit.modified_user_id = missing.id
                    WHERE NOT missing.is_active AND audit.event_type IN (102, 103, 104)
                    ORDER BY audit.modified_user_id, audit.event_time DESC, audit.id DESC
                )
                INSERT INTO zulip.zerver_realmauditlog
                    (realm_id, modified_user_id, event_type, event_time, backfilled, extra_data)
                SELECT realm_id, id, 101, date_joined, true, '{}'::jsonb FROM missing
                UNION ALL
                SELECT missing.realm_id, missing.id, 103, statement_timestamp(), true, '{}'::jsonb
                FROM missing
                LEFT JOIN latest_activation ON latest_activation.modified_user_id = missing.id
                WHERE NOT missing.is_active AND latest_activation.event_type IS DISTINCT FROM 103
             $sql$]),
            ('0804_backfill_user_created_audit_logs',
             '0805_fix_deleteduser_email', ARRAY[$sql$
                UPDATE zulip.zerver_userprofile SET email = delivery_email
                WHERE NOT is_active AND (email ILIKE '%@https://%' OR email ILIKE '%@http://%')
             $sql$]),
            ('0805_fix_deleteduser_email',
             '0806_stream_default_push_notifications', ARRAY[
                'ALTER TABLE zulip.zerver_stream ADD COLUMN default_push_notifications boolean DEFAULT false NOT NULL'
             ]),
            ('0806_stream_default_push_notifications',
             '0807_usertopic_zerver_usertopic_user_visibility_recipient_idx', ARRAY[$sql$
                CREATE INDEX zerver_usertopic_user_visibility_recipient_idx
                ON zulip.zerver_usertopic (user_profile_id, visibility_policy, recipient_id, upper(topic_name))
             $sql$, 'ANALYZE zulip.zerver_usertopic']),
            ('0807_usertopic_zerver_usertopic_user_visibility_recipient_idx',
             '0808_message_topic_indexes_nulls_first', ARRAY[
                'ALTER INDEX zulip.zerver_message_realm_upper_subject RENAME TO zerver_message_realm_upper_subject_nulls_last',
                'ALTER INDEX zulip.zerver_message_realm_recipient_upper_subject RENAME TO zerver_message_realm_recipient_upper_subject_nulls_last',
                'ALTER INDEX zulip.zerver_message_realm_recipient_subject RENAME TO zerver_message_realm_recipient_subject_nulls_last',
                'ALTER INDEX zulip.zerver_message_realm_id RENAME TO zerver_message_realm_id_nulls_last',
                $sql$CREATE INDEX zerver_message_realm_upper_subject
                    ON zulip.zerver_message (realm_id, upper(subject), id DESC)
                    WHERE is_channel_message$sql$,
                $sql$CREATE INDEX zerver_message_realm_recipient_upper_subject
                    ON zulip.zerver_message (realm_id, recipient_id, upper(subject), id DESC)
                    WHERE is_channel_message$sql$,
                $sql$CREATE INDEX zerver_message_realm_recipient_subject
                    ON zulip.zerver_message (realm_id, recipient_id, subject, id DESC)
                    WHERE is_channel_message$sql$,
                'CREATE INDEX zerver_message_realm_id ON zulip.zerver_message (realm_id, id DESC)',
                'ANALYZE zulip.zerver_message'
             ]),
            ('0808_message_topic_indexes_nulls_first',
             '0809_remove_message_nulls_last_topic_indexes', ARRAY[$sql$
                DROP INDEX zulip.zerver_message_realm_upper_subject_nulls_last,
                    zulip.zerver_message_realm_recipient_upper_subject_nulls_last,
                    zulip.zerver_message_realm_recipient_subject_nulls_last,
                    zulip.zerver_message_realm_id_nulls_last
             $sql$]),
            ('0809_remove_message_nulls_last_topic_indexes',
             '0810_delete_unused_anonymous_groups', ARRAY[$sql$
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
                        (direct_message_initiator_group_id), (direct_message_permission_group_id),
                        (workplace_users_group_id)
                    ) AS realm_settings(group_id)
                )
                SELECT g.id FROM zulip.zerver_usergroup AS g
                WHERE NOT EXISTS (
                    SELECT FROM zulip.zerver_namedusergroup WHERE usergroup_ptr_id = g.id
                ) AND NOT EXISTS (
                    SELECT FROM used WHERE used.realm_id = g.realm_id AND used.group_id = g.id
                )
             $sql$, $sql$
                DELETE FROM zulip.zerver_usergroupmembership AS membership
                USING pg_temp.zulip_unused_groups AS unused WHERE membership.user_group_id = unused.id
             $sql$, $sql$
                DELETE FROM zulip.zerver_groupgroupmembership AS membership
                USING pg_temp.zulip_unused_groups AS unused WHERE membership.supergroup_id = unused.id
             $sql$, $sql$
                DELETE FROM zulip.zerver_usergroup AS g
                USING pg_temp.zulip_unused_groups AS unused WHERE g.id = unused.id
             $sql$]),
            -- The hide_link_previews bit did not change PostgreSQL's column type.
            ('0810_delete_unused_anonymous_groups',
             '0811_usermessage_add_hide_link_previews', ARRAY[]::text[]),
            ('0811_usermessage_add_hide_link_previews',
             '0812_delete_inaccessible_user_topics', ARRAY[$sql$
                DO $cleanup$
                DECLARE
                    last_id bigint := 0;
                BEGIN
                    LOOP
                        WITH RECURSIVE candidates AS MATERIALIZED (
                            SELECT topic.id, topic.user_profile_id, profile.role,
                                channel.can_subscribe_group_id, channel.can_add_subscribers_group_id
                            FROM zulip.zerver_usertopic AS topic
                            JOIN zulip.zerver_stream AS channel ON channel.id = topic.stream_id
                            JOIN zulip.zerver_userprofile AS profile ON profile.id = topic.user_profile_id
                            WHERE topic.id > last_id
                                AND NOT channel.is_web_public
                                AND (channel.invite_only OR profile.role = 600)
                                AND NOT EXISTS (
                                    SELECT FROM zulip.zerver_subscription AS subscription
                                    WHERE subscription.recipient_id = topic.recipient_id
                                        AND subscription.user_profile_id = topic.user_profile_id
                                        AND subscription.active
                                )
                            ORDER BY topic.id
                            LIMIT 1000
                        ), members(user_id, group_id) AS (
                            SELECT membership.user_profile_id, membership.user_group_id
                            FROM zulip.zerver_usergroupmembership AS membership
                            WHERE membership.user_profile_id IN (
                                SELECT user_profile_id FROM candidates WHERE role <> 600
                            )
                            UNION
                            SELECT members.user_id, relationship.supergroup_id
                            FROM members
                            JOIN zulip.zerver_groupgroupmembership AS relationship
                                ON relationship.subgroup_id = members.group_id
                        ), removed AS (
                            DELETE FROM zulip.zerver_usertopic AS topic
                            USING candidates AS candidate
                            WHERE topic.id = candidate.id AND (candidate.role = 600 OR NOT EXISTS (
                                SELECT FROM members WHERE members.user_id = candidate.user_profile_id
                                    AND members.group_id IN (
                                        candidate.can_subscribe_group_id, candidate.can_add_subscribers_group_id
                                    )
                            ))
                        )
                        SELECT max(id) INTO last_id FROM candidates;
                        EXIT WHEN last_id IS NULL;
                    END LOOP;
                END
                $cleanup$
             $sql$])
        ) AS steps(predecessor, name, statements)
        ORDER BY name
    LOOP
        IF NOT EXISTS (
            SELECT FROM zulip.django_migrations
            WHERE app = 'zerver' AND name = migration.predecessor
        ) THEN
            RAISE EXCEPTION 'Missing prerequisite zerver migration %', migration.predecessor;
        END IF;
        IF EXISTS (
            SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = migration.name
        ) THEN
            CONTINUE;
        END IF;

        FOREACH statement IN ARRAY migration.statements LOOP
            EXECUTE statement;
        END LOOP;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', migration.name, clock_timestamp());
    END LOOP;
END
$upgrade$;
