-- Apply only to a disposable database at 0640.
BEGIN;
SET LOCAL search_path = pg_catalog, zulip;

DELETE FROM django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0632' AND '0640';
ALTER TABLE zerver_preregistrationrealm DROP COLUMN data_import_metadata;
ALTER TABLE zerver_namedusergroup DROP COLUMN can_remove_members_group_id;
ALTER TABLE zerver_stream DROP COLUMN can_administer_channel_group_id;

-- Earlier fixtures synthesized some organizations without every system group.
-- Give those organizations the existing nobody group the historical backfill expects.
WITH missing AS (
    SELECT realm.id FROM zerver_realm AS realm WHERE NOT EXISTS (
        SELECT FROM zerver_namedusergroup AS named
        WHERE named.realm_id = realm.id AND named.is_system_group AND named.name = 'role:nobody'
    )
), created AS (
    INSERT INTO zerver_usergroup (realm_id) SELECT id FROM missing RETURNING id, realm_id
)
INSERT INTO zerver_namedusergroup
SELECT restored.*
FROM created
CROSS JOIN LATERAL (
    SELECT * FROM zerver_namedusergroup WHERE is_system_group AND name = 'role:nobody' ORDER BY usergroup_ptr_id LIMIT 1
) AS template
CROSS JOIN LATERAL jsonb_populate_record(NULL::zerver_namedusergroup, to_jsonb(template) ||
    jsonb_build_object('usergroup_ptr_id', created.id, 'realm_id', created.realm_id,
        'creator_id', NULL, 'can_add_members_group_id', created.id, 'can_join_group_id', created.id,
        'can_leave_group_id', created.id, 'can_manage_group_id', created.id, 'can_mention_group_id', created.id)) AS restored;
SET CONSTRAINTS ALL IMMEDIATE;
SET CONSTRAINTS ALL DEFERRED;
INSERT INTO zerver_preregistrationrealm (name, org_type, default_language, string_id, email, status)
VALUES ('Legacy import', 0, 'zh-hant', 'legacy-import', 'legacy-import@example.test', 0);
UPDATE zerver_realm SET default_language = 'zh-hant' WHERE string_id = '';
UPDATE zerver_userprofile AS account SET default_language = 'zh-hant'
FROM zerver_realm AS realm WHERE account.realm_id = realm.id AND realm.string_id = '' AND account.role = 100;
COMMIT;
