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

-- The synthetic peer used to test cross-realm references does not have
-- the members group that a real organization acquired before this version.
WITH members AS (
    INSERT INTO zerver_usergroup (realm_id)
    SELECT realm.id FROM zerver_realm AS realm WHERE realm.string_id = 'upgrade-0792-peer'
    AND NOT EXISTS (SELECT FROM zerver_namedusergroup AS named
        WHERE named.realm_id = realm.id AND named.name = 'role:members' AND named.is_system_group)
    RETURNING id, realm_id
)
INSERT INTO zerver_namedusergroup
    (usergroup_ptr_id, name, description, is_system_group, realm_id,
     can_mention_group_id, can_manage_group_id, can_join_group_id, can_add_members_group_id,
     can_leave_group_id, can_remove_members_group_id)
SELECT id, 'role:members', '', true, realm_id, id, id, id, id, id, id FROM members;
COMMIT;
