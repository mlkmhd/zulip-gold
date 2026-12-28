LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

DO $upgrade$
DECLARE
    original_search_path text := current_setting('search_path');
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND substring(name FROM '^[0-9]{4}') BETWEEN '0695' AND '0822'
    ) THEN
        RETURN;
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0689_mark_navigation_tour_video_as_read'
    ) THEN
        RAISE EXCEPTION 'Missing prerequisite zerver migration 0689_mark_navigation_tour_video_as_read';
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0690_message_is_channel_message'
    ) THEN
        ALTER TABLE zulip.zerver_message ADD COLUMN is_channel_message boolean DEFAULT true;
        ALTER TABLE zulip.zerver_message ALTER COLUMN is_channel_message DROP DEFAULT;
        ALTER TABLE zulip.zerver_archivedmessage ADD COLUMN is_channel_message boolean DEFAULT true;
        ALTER TABLE zulip.zerver_archivedmessage ALTER COLUMN is_channel_message DROP DEFAULT;
        CREATE INDEX zerver_message_is_channel_message_ca4058ca ON zulip.zerver_message (is_channel_message);
        CREATE INDEX zerver_archivedmessage_is_channel_message_3eda715b ON zulip.zerver_archivedmessage (is_channel_message);
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0690_message_is_channel_message', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0691_backfill_message_is_channel_message'
    ) THEN
        PERFORM set_config('search_path', 'pg_catalog, zulip', true);
        UPDATE zulip.zerver_message AS message SET is_channel_message = recipient.type = 2
        FROM zulip.zerver_recipient AS recipient
        WHERE recipient.id = message.recipient_id AND message.is_channel_message IS DISTINCT FROM (recipient.type = 2);
        UPDATE zulip.zerver_archivedmessage AS message SET is_channel_message = recipient.type = 2
        FROM zulip.zerver_recipient AS recipient
        WHERE recipient.id = message.recipient_id AND message.is_channel_message IS DISTINCT FROM (recipient.type = 2);
        SET CONSTRAINTS ALL IMMEDIATE;
        SET CONSTRAINTS ALL DEFERRED;
        PERFORM set_config('search_path', original_search_path, true);
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0691_backfill_message_is_channel_message', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0692_alter_message_is_channel_message'
    ) THEN
        ALTER TABLE zulip.zerver_message ALTER COLUMN is_channel_message SET NOT NULL;
        ALTER TABLE zulip.zerver_archivedmessage ALTER COLUMN is_channel_message SET NOT NULL;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0692_alter_message_is_channel_message', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0693_add_conditional_indexes_for_topic'
    ) THEN
        ALTER INDEX zulip.zerver_message_realm_upper_subject RENAME TO zerver_message_realm_upper_subject_all;
        ALTER INDEX zulip.zerver_message_realm_recipient_upper_subject RENAME TO zerver_message_realm_recipient_upper_subject_all;
        ALTER INDEX zulip.zerver_message_realm_recipient_subject RENAME TO zerver_message_realm_recipient_subject_all;
        CREATE INDEX zerver_message_realm_upper_subject
            ON zulip.zerver_message (realm_id, upper(subject), id DESC NULLS LAST) WHERE is_channel_message;
        CREATE INDEX zerver_message_realm_recipient_upper_subject
            ON zulip.zerver_message (realm_id, recipient_id, upper(subject), id DESC NULLS LAST) WHERE is_channel_message;
        CREATE INDEX zerver_message_realm_recipient_subject
            ON zulip.zerver_message (realm_id, recipient_id, subject, id DESC NULLS LAST) WHERE is_channel_message;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0693_add_conditional_indexes_for_topic', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0694_remove_message_unconditional_topic_indexes'
    ) THEN
        DROP INDEX zulip.zerver_message_realm_upper_subject_all, zulip.zerver_message_realm_recipient_upper_subject_all,
            zulip.zerver_message_realm_recipient_subject_all;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0694_remove_message_unconditional_topic_indexes', clock_timestamp());
    END IF;

    CREATE STATISTICS IF NOT EXISTS zulip.zerver_message_subject_is_channel_message
        ON subject, is_channel_message FROM zulip.zerver_message;
    ALTER STATISTICS zulip.zerver_message_subject_is_channel_message SET STATISTICS 1500;
    ANALYZE zulip.zerver_message;
    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0695_is_channel_message_stats', clock_timestamp());
END
$upgrade$;
