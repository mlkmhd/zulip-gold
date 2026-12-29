LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

DO $upgrade$
DECLARE
    removed_rows bigint;
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name <> '0517_resort_edit_history'
        AND (name = '0001_squashed_0569'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0502' AND '0575'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0577' AND '0621'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0623' AND '0638'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0640' AND '0822')
    ) THEN
        RETURN;
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0500_realm_zulip_update_announcements_stream'
    ) THEN
        RAISE EXCEPTION 'Missing prerequisite zerver migration 0500_realm_zulip_update_announcements_stream';
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0501_delete_dangling_usermessages'
    ) THEN
        -- Apply the historical message-access cleanup using the original migration's SQL.
        CREATE TEMPORARY TABLE pg_temp.legacy_message_access ON COMMIT DROP AS (
          WITH messages_with_dangling_usermessages AS (
            SELECT zulip.zerver_message.id AS message_id,
                   ARRAY_AGG(DISTINCT zulip.zerver_usermessage.id) AS extra_usermessage_ids,
                   edit_history::jsonb

              FROM zulip.zerver_message

              JOIN zulip.zerver_stream
                ON zulip.zerver_stream.recipient_id = zulip.zerver_message.recipient_id

              JOIN zulip.zerver_usermessage
                ON zulip.zerver_usermessage.message_id = zulip.zerver_message.id

              LEFT JOIN zulip.zerver_subscription
                ON zulip.zerver_subscription.recipient_id = zulip.zerver_stream.recipient_id
               AND zulip.zerver_subscription.user_profile_id = zulip.zerver_usermessage.user_profile_id

             WHERE zulip.zerver_stream.invite_only
               AND zulip.zerver_subscription.id IS NULL
               AND zulip.zerver_message.edit_history IS NOT NULL

             GROUP BY zulip.zerver_message.id
          )
          SELECT message_id,
                 extra_usermessage_ids,
                 (history_entry->>'timestamp') AS timestamp_moved,
                 (history_entry->>'prev_stream')::numeric AS moved_from_stream_id,
                 (history_entry->>'stream')::numeric AS moved_to_stream_id
            FROM messages_with_dangling_usermessages
           CROSS JOIN JSONB_ARRAY_ELEMENTS(edit_history) AS history_entry
           WHERE history_entry->>'prev_stream' IS NOT NULL
           ORDER BY 1 ASC
        );

        INSERT INTO pg_temp.legacy_message_access (
          WITH other_messages AS (
            SELECT messages_in_topic.id AS message_id,
                   messages_in_topic.recipient_id,
                   UPPER(messages_in_topic.subject) AS upper_topic,
                   messages_in_topic.date_sent
              FROM pg_temp.legacy_message_access

              JOIN zulip.zerver_message bad_message
                ON pg_temp.legacy_message_access.message_id = bad_message.id

              JOIN zulip.zerver_message messages_in_topic
                ON bad_message.recipient_id = messages_in_topic.recipient_id
               AND UPPER(bad_message.subject) = UPPER(messages_in_topic.subject)

             WHERE TO_TIMESTAMP(timestamp_moved::numeric) < (
                       SELECT applied FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0310_jsonfield'
                   )
               AND messages_in_topic.date_sent < TO_TIMESTAMP(timestamp_moved::numeric)
               AND messages_in_topic.id NOT IN (SELECT already.message_id FROM pg_temp.legacy_message_access already)

             GROUP BY 1
          ),
          other_bad_messages AS (
            SELECT other_messages.message_id,
                   other_messages.recipient_id,
                   other_messages.upper_topic,
                   other_messages.date_sent,
                   ARRAY_AGG(DISTINCT zulip.zerver_usermessage.id) as extra_usermessage_ids

              FROM other_messages

              JOIN zulip.zerver_usermessage
                ON zulip.zerver_usermessage.message_id = other_messages.message_id

              LEFT JOIN zulip.zerver_subscription
                ON zulip.zerver_subscription.recipient_id = other_messages.recipient_id
               AND zulip.zerver_subscription.user_profile_id = zulip.zerver_usermessage.user_profile_id

             WHERE zulip.zerver_subscription.id IS NULL

             GROUP BY 1, 2, 3, 4
          )
          SELECT other_bad_messages.message_id,
                 other_bad_messages.extra_usermessage_ids,
                 move_trigger.timestamp_moved,
                 move_trigger.moved_from_stream_id,
                 move_trigger.moved_to_stream_id
            FROM other_bad_messages
            LEFT JOIN LATERAL (
              SELECT pg_temp.legacy_message_access.*
                FROM pg_temp.legacy_message_access
                JOIN zulip.zerver_message
                  ON zulip.zerver_message.id = pg_temp.legacy_message_access.message_id
                JOIN zulip.zerver_stream
                  ON zulip.zerver_stream.recipient_id = zulip.zerver_message.recipient_id
                 AND pg_temp.legacy_message_access.moved_to_stream_id = zulip.zerver_stream.id
               WHERE other_bad_messages.recipient_id = zulip.zerver_message.recipient_id
                 AND other_bad_messages.upper_topic = UPPER(zulip.zerver_message.subject)
                 AND TO_TIMESTAMP(pg_temp.legacy_message_access.timestamp_moved::numeric) > other_bad_messages.date_sent
               ORDER BY pg_temp.legacy_message_access.message_id ASC, pg_temp.legacy_message_access.timestamp_moved ASC
               LIMIT 1
            ) move_trigger ON true
        );

        DELETE FROM zulip.zerver_usermessage
        WHERE id IN (SELECT unnest(extra_usermessage_ids) FROM pg_temp.legacy_message_access);
        GET DIAGNOSTICS removed_rows = ROW_COUNT;
        IF removed_rows > 0 THEN
            RAISE NOTICE 'Removed % stale per-user message records', removed_rows;
        END IF;

        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0501_delete_dangling_usermessages', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0501_mark_introduce_zulip_view_modals_as_read'
    ) THEN
        INSERT INTO zulip.zerver_onboardingstep (user_id, onboarding_step, timestamp)
        SELECT profile.id, step, statement_timestamp() FROM zulip.zerver_userprofile AS profile
        CROSS JOIN unnest(ARRAY['intro_inbox_view_modal', 'intro_recent_view_modal']) AS steps(step)
        WHERE profile.id > 0 AND NOT profile.is_bot AND NOT profile.is_mirror_dummy
        AND NOT EXISTS (
            SELECT FROM zulip.zerver_onboardingstep AS seen
            WHERE seen.user_id = profile.id AND seen.onboarding_step = steps.step
        );
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0501_mark_introduce_zulip_view_modals_as_read', clock_timestamp());
    END IF;

    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0502_merge_20240319_2236', clock_timestamp());
    SET CONSTRAINTS ALL IMMEDIATE;
    SET CONSTRAINTS ALL DEFERRED;
END
$upgrade$;
