LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

DO $upgrade$
DECLARE
    dependent_table text;
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name IN (
            '0803_delete_orphan_recipients_and_huddles', '0812_delete_inaccessible_user_topics'
        )
    ) THEN
        RETURN;
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations
        WHERE app = 'zerver' AND name = '0800_cleanup_case_mismatched_legacy_apns_tokens'
    ) THEN
        RAISE EXCEPTION 'Missing prerequisite zerver migration 0800_cleanup_case_mismatched_legacy_apns_tokens';
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations
        WHERE app = 'zerver' AND name = '0801_realmexport_backfill_export_from_prior_server_status'
    ) THEN
        UPDATE zulip.zerver_realmexport SET status = 6
        WHERE status = 3 AND export_path IS NULL AND acting_user_id IS NOT NULL;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0801_realmexport_backfill_export_from_prior_server_status', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations
        WHERE app = 'zerver' AND name = '0802_realmexport_restore_command_line_export_status'
    ) THEN
        -- Earlier versions of 0801 also changed command-line export records.
        UPDATE zulip.zerver_realmexport SET status = 3
        WHERE status = 6 AND acting_user_id IS NULL;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0802_realmexport_restore_command_line_export_status', clock_timestamp());
    END IF;

    CREATE TEMP TABLE zulip_orphan_recipients ON COMMIT DROP AS
    SELECT recipient.id, recipient.type, recipient.type_id
    FROM zulip.zerver_recipient AS recipient
    WHERE (recipient.type = 2 AND NOT EXISTS (
        SELECT FROM zulip.zerver_stream AS stream WHERE stream.id = recipient.type_id
    )) OR (recipient.type = 3 AND NOT EXISTS (
        SELECT FROM zulip.zerver_subscription AS subscription
        JOIN zulip.zerver_userprofile AS profile ON profile.id = subscription.user_profile_id
        WHERE subscription.recipient_id = recipient.id AND profile.delivery_email NOT IN (
            'notification-bot@zulip.com', 'welcome-bot@zulip.com', 'emailgateway@zulip.com'
        )
    ));

    IF EXISTS (SELECT FROM pg_temp.zulip_orphan_recipients) THEN
        ANALYZE pg_temp.zulip_orphan_recipients;
        CREATE TEMP TABLE zulip_orphan_messages ON COMMIT DROP AS
        SELECT message.id FROM zulip.zerver_message AS message
        JOIN pg_temp.zulip_orphan_recipients AS orphan ON orphan.id = message.recipient_id;

        CREATE TEMP TABLE zulip_orphan_archived_messages ON COMMIT DROP AS
        SELECT message.id FROM zulip.zerver_archivedmessage AS message
        JOIN pg_temp.zulip_orphan_recipients AS orphan ON orphan.id = message.recipient_id;

        CREATE TEMP TABLE zulip_orphan_scheduled_messages ON COMMIT DROP AS
        SELECT scheduled.id FROM zulip.zerver_scheduledmessage AS scheduled
        JOIN pg_temp.zulip_orphan_recipients AS orphan ON orphan.id = scheduled.recipient_id
        UNION
        SELECT scheduled.id FROM zulip.zerver_scheduledmessage AS scheduled
        JOIN pg_temp.zulip_orphan_messages AS orphan ON orphan.id = scheduled.delivered_message_id;

        -- PostgreSQL's foreign keys defer checks. Django supplies the cascade
        -- and SET NULL behavior in its ORM, so apply it before deleting parents.
        FOREACH dependent_table IN ARRAY ARRAY[
            'zerver_attachment_messages', 'zerver_missedmessageemailaddress',
            'zerver_onboardingusermessage', 'zerver_reaction', 'zerver_scheduledmessagenotificationemail',
            'zerver_submessage', 'zerver_usermessage'
        ] LOOP
            EXECUTE format('DELETE FROM zulip.%I AS child USING pg_temp.zulip_orphan_messages AS orphan
                WHERE child.message_id = orphan.id', dependent_table);
        END LOOP;
        FOREACH dependent_table IN ARRAY ARRAY[
            'zerver_archivedreaction', 'zerver_archivedsubmessage', 'zerver_archivedusermessage'
        ] LOOP
            EXECUTE format('DELETE FROM zulip.%I AS child USING pg_temp.zulip_orphan_archived_messages AS orphan
                WHERE child.message_id = orphan.id', dependent_table);
        END LOOP;
        DELETE FROM zulip.zerver_archivedattachment_messages AS child
        USING pg_temp.zulip_orphan_archived_messages AS orphan WHERE child.archivedmessage_id = orphan.id;
        DELETE FROM zulip.zerver_attachment_scheduled_messages AS child
        USING pg_temp.zulip_orphan_scheduled_messages AS orphan WHERE child.scheduledmessage_id = orphan.id;
        DELETE FROM zulip.zerver_scheduledmessage AS scheduled
        USING pg_temp.zulip_orphan_scheduled_messages AS orphan WHERE scheduled.id = orphan.id;
        DELETE FROM zulip.zerver_archivedmessage AS message
        USING pg_temp.zulip_orphan_archived_messages AS orphan WHERE message.id = orphan.id;
        DELETE FROM zulip.zerver_message AS message
        USING pg_temp.zulip_orphan_messages AS orphan WHERE message.id = orphan.id;
        DELETE FROM zulip.zerver_subscription AS subscription
        USING pg_temp.zulip_orphan_recipients AS orphan WHERE subscription.recipient_id = orphan.id;
        DELETE FROM zulip.zerver_usertopic AS topic
        USING pg_temp.zulip_orphan_recipients AS orphan WHERE topic.recipient_id = orphan.id;

        UPDATE zulip.zerver_stream AS stream SET recipient_id = NULL
        FROM pg_temp.zulip_orphan_recipients AS orphan WHERE stream.recipient_id = orphan.id;
        UPDATE zulip.zerver_draft AS draft SET recipient_id = NULL
        FROM pg_temp.zulip_orphan_recipients AS orphan WHERE draft.recipient_id = orphan.id;
        UPDATE zulip.zerver_huddle AS huddle SET recipient_id = NULL
        FROM pg_temp.zulip_orphan_recipients AS orphan WHERE huddle.recipient_id = orphan.id;
        DELETE FROM zulip.zerver_huddle AS huddle
        USING pg_temp.zulip_orphan_recipients AS orphan WHERE orphan.type = 3 AND huddle.id = orphan.type_id;
        DELETE FROM zulip.zerver_recipient AS recipient
        USING pg_temp.zulip_orphan_recipients AS orphan WHERE recipient.id = orphan.id;

        -- Later migrations alter tables touched by these deferred checks.
        SET CONSTRAINTS ALL IMMEDIATE;
        SET CONSTRAINTS ALL DEFERRED;
    END IF;

    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0803_delete_orphan_recipients_and_huddles', clock_timestamp());
END
$upgrade$;
