-- Apply only to a disposable database at 0739.
BEGIN;
SET LOCAL search_path = pg_catalog, zulip;

ALTER TABLE zerver_stream DROP COLUMN can_delete_own_message_group_id;
ALTER TABLE zerver_realm DROP COLUMN can_set_delete_message_policy_group_id;

-- The peer organization added by the 0792 fixture needs its system role.
WITH peer_group AS (
    INSERT INTO zerver_usergroup (realm_id)
    SELECT id FROM zerver_realm WHERE string_id = 'upgrade-0792-peer'
    RETURNING id, realm_id
)
INSERT INTO zerver_namedusergroup (
    usergroup_ptr_id, name, description, is_system_group, realm_id, can_mention_group_id,
    can_manage_group_id, can_join_group_id, can_add_members_group_id, can_leave_group_id,
    can_remove_members_group_id
)
SELECT id, 'role:moderators', '', true, realm_id, id, id, id, id, id, id
FROM peer_group;

DELETE FROM django_migrations WHERE app = 'zerver'
AND substring(name FROM '^[0-9]{4}') BETWEEN '0734' AND '0739';
COMMIT;
