-- Apply only to a disposable database at 0718.
BEGIN;
SET LOCAL search_path = pg_catalog, zulip;

ALTER TABLE zerver_stream DROP COLUMN topics_policy;
DELETE FROM django_migrations WHERE app = 'zerver'
    AND name IN ('0717_stream_topics_policy', '0718_fix_topics_for_direct_messages');

DO $seed$
DECLARE
    target record;
BEGIN
    FOR target IN SELECT * FROM (VALUES
        ('zerver_message', 'preserve self'),
        ('zerver_archivedmessage', 'preserve archived'),
        ('zerver_scheduledmessage', 'preserve scheduled')
    ) AS targets(table_name, existing_content) LOOP
        EXECUTE format($insert$
            INSERT INTO %1$I
            SELECT (jsonb_populate_record(NULL::%1$I, to_jsonb(message) || jsonb_build_object(
                'id', nextval(pg_get_serial_sequence(%2$L, 'id')),
                'recipient_id', (SELECT recipient_id FROM zerver_stream
                    WHERE realm_id = message.realm_id ORDER BY id LIMIT 1),
                'is_channel_message', true, 'subject', 'Channel topic', 'content', 'Preserve channel topic'
            ))).*
            FROM %1$I AS message WHERE content = %3$L
        $insert$, target.table_name, 'zulip.' || target.table_name, target.existing_content);
    END LOOP;
END
$seed$;
DELETE FROM fts_update_log;
COMMIT;
