-- Apply only to a disposable database at 0671.
BEGIN;
SET LOCAL search_path = pg_catalog, zulip;

DELETE FROM django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0664' AND '0671';
ALTER TABLE zerver_realmuserdefault DROP COLUMN hide_ai_features;
ALTER TABLE zerver_userprofile DROP COLUMN hide_ai_features;
ALTER TABLE zerver_realm DROP COLUMN can_mention_many_users_group_id, DROP COLUMN can_summarize_topics_group_id,
    ADD COLUMN wildcard_mention_policy smallint NOT NULL DEFAULT 1;
UPDATE zerver_realm SET wildcard_mention_policy = 5 WHERE string_id = '';
UPDATE zerver_realm SET wildcard_mention_policy = 2 WHERE string_id = 'upgrade-0792-peer';

-- Supply the default group for the synthetic cross-realm fixture as on a real organization.
WITH groups AS (
    INSERT INTO zerver_usergroup (realm_id) SELECT realm.id FROM zerver_realm AS realm
    WHERE NOT EXISTS (SELECT FROM zerver_namedusergroup AS group_row
        WHERE group_row.realm_id = realm.id AND group_row.name = 'role:everyone' AND group_row.is_system_group)
    RETURNING id, realm_id
)
INSERT INTO zerver_namedusergroup
    (usergroup_ptr_id, name, description, is_system_group, realm_id,
     can_mention_group_id, can_manage_group_id, can_join_group_id, can_add_members_group_id,
     can_leave_group_id, can_remove_members_group_id)
SELECT id, 'role:everyone', '', true, realm_id, id, id, id, id, id, id FROM groups;

COMMIT;
