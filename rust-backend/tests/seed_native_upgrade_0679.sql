-- Apply only to a disposable database at 0684.
BEGIN;
SET LOCAL search_path = pg_catalog, zulip;

DELETE FROM django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0680' AND '0684';
ALTER TABLE zerver_realm DROP COLUMN can_manage_billing_group_id;
ALTER TABLE zerver_userprofile ADD COLUMN is_billing_admin boolean NOT NULL DEFAULT false;
UPDATE zerver_userprofile SET is_billing_admin = true WHERE id = (
    SELECT profile.id FROM zerver_userprofile AS profile JOIN zerver_realm AS realm ON realm.id = profile.realm_id
    WHERE realm.string_id = '' AND profile.role = 100 AND profile.is_active AND NOT profile.is_bot
    ORDER BY profile.id LIMIT 1
);

-- The synthetic peer used to test cross-realm references needs the same owners group as a real organization.
WITH owners AS (
    INSERT INTO zerver_usergroup (realm_id)
    SELECT realm.id FROM zerver_realm AS realm WHERE realm.string_id = 'upgrade-0792-peer'
    AND NOT EXISTS (SELECT FROM zerver_namedusergroup AS group_row
        WHERE group_row.realm_id = realm.id AND group_row.name = 'role:owners' AND group_row.is_system_group)
    RETURNING id, realm_id
)
INSERT INTO zerver_namedusergroup
    (usergroup_ptr_id, name, description, is_system_group, realm_id,
     can_mention_group_id, can_manage_group_id, can_join_group_id, can_add_members_group_id,
     can_leave_group_id, can_remove_members_group_id)
SELECT id, 'role:owners', '', true, realm_id, id, id, id, id, id, id FROM owners;

DO $fixture$
DECLARE
    table_name text;
BEGIN
    FOREACH table_name IN ARRAY ARRAY['zerver_message', 'zerver_archivedmessage', 'zerver_scheduledmessage'] LOOP
        EXECUTE format($insert$
            INSERT INTO %1$I SELECT (jsonb_populate_record(NULL::%1$I, to_jsonb(message) || jsonb_build_object(
                'id', nextval(pg_get_serial_sequence(%2$L, 'id')), 'subject', 'General Chat',
                'content', 'Legacy general chat'
            ))).*
            FROM %1$I AS message WHERE content = 'Preserve channel topic'
        $insert$, table_name, 'zulip.' || table_name);
    END LOOP;
END
$fixture$;
INSERT INTO zerver_usertopic (user_profile_id, stream_id, recipient_id, topic_name, last_updated, visibility_policy)
SELECT message.sender_id, stream.id, stream.recipient_id, 'GENERAL CHAT', '2024-12-20 10:00:00+00', 2
FROM zerver_message AS message JOIN zerver_stream AS stream ON stream.recipient_id = message.recipient_id
WHERE message.content = 'Legacy general chat';

COMMIT;
