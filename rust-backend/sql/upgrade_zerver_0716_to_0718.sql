LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

DO $upgrade$
DECLARE
    message_table text;
    original_search_path text := current_setting('search_path');
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND substring(name FROM '^[0-9]{4}') BETWEEN '0718' AND '0822'
    ) THEN
        RETURN;
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0717_stream_topics_policy'
    ) THEN
        IF NOT EXISTS (
            SELECT FROM zulip.django_migrations WHERE app = 'zerver'
            AND name = '0716_alter_realm_can_set_topics_policy_group'
        ) THEN
            RAISE EXCEPTION 'Missing prerequisite zerver migration 0716_alter_realm_can_set_topics_policy_group';
        END IF;
        ALTER TABLE zulip.zerver_stream
            ADD COLUMN topics_policy smallint DEFAULT 1 NOT NULL CHECK (topics_policy >= 0);
        ALTER TABLE zulip.zerver_stream ALTER COLUMN topics_policy DROP DEFAULT;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0717_stream_topics_policy', clock_timestamp());
    END IF;

    -- The message search trigger refers to its queue table by unqualified name.
    PERFORM set_config('search_path', 'pg_catalog, zulip', true);
    FOREACH message_table IN ARRAY ARRAY['zerver_message', 'zerver_archivedmessage', 'zerver_scheduledmessage'] LOOP
        EXECUTE format($backfill$
            UPDATE zulip.%I AS message SET subject = chr(7)
            FROM zulip.zerver_recipient AS recipient
            WHERE message.id >= 1 AND message.recipient_id = recipient.id
                AND recipient.type <> 2 AND message.subject <> chr(7)
        $backfill$, message_table);
    END LOOP;
    ANALYZE zulip.zerver_message;
    PERFORM set_config('search_path', original_search_path, true);
    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0718_fix_topics_for_direct_messages', clock_timestamp());
END
$upgrade$;
