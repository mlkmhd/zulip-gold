-- Both legacy recipient migrations use the same dependent-table cleanup.
CREATE PROCEDURE pg_temp.zulip_delete_orphan_recipients()
LANGUAGE plpgsql AS $delete_orphans$
DECLARE
    dependent_table text;
BEGIN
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
        DROP TABLE pg_temp.zulip_orphan_scheduled_messages,
            pg_temp.zulip_orphan_archived_messages, pg_temp.zulip_orphan_messages;
    END IF;
    DROP TABLE pg_temp.zulip_orphan_recipients;
END
$delete_orphans$;
