-- Apply only to a disposable database at 0602. Leave 0622 recorded.
BEGIN;
SET LOCAL search_path = pg_catalog, zulip;
DELETE FROM django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0599' AND '0602';
-- Some earlier fixture organizations were created with only the groups used
-- by their own tests. Supply the administrator groups present in real realms.
WITH missing AS (
    SELECT realm.id FROM zerver_realm AS realm WHERE NOT EXISTS (
        SELECT FROM zerver_namedusergroup AS named
        WHERE named.realm_id = realm.id AND named.is_system_group AND named.name = 'role:administrators'
    )
), created AS (
    INSERT INTO zerver_usergroup (realm_id) SELECT id FROM missing RETURNING id, realm_id
)
INSERT INTO zerver_namedusergroup
SELECT restored.* FROM created
JOIN zerver_namedusergroup AS nobody ON nobody.realm_id = created.realm_id
    AND nobody.is_system_group AND nobody.name = 'role:nobody'
CROSS JOIN LATERAL jsonb_populate_record(NULL::zerver_namedusergroup, to_jsonb(nobody) ||
    jsonb_build_object('usergroup_ptr_id', created.id, 'name', 'role:administrators',
        'description', 'Administrators of this organization')) AS restored;
SET CONSTRAINTS ALL IMMEDIATE;
SET CONSTRAINTS ALL DEFERRED;
ALTER TABLE zerver_namedusergroup DROP COLUMN can_add_members_group_id;
UPDATE zerver_realm AS realm SET can_manage_all_groups_id = legacy.usergroup_ptr_id
FROM zerver_namedusergroup AS legacy WHERE legacy.realm_id = realm.id AND legacy.is_system_group
    AND legacy.name = CASE realm.string_id WHEN '' THEN 'role:members' WHEN 'system-test' THEN 'role:owners'
                      ELSE 'role:everyone' END;
COMMIT;
