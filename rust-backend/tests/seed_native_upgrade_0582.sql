-- Apply only to a disposable database at 0587. Leave 0622 recorded.
BEGIN;
SET LOCAL search_path = pg_catalog, zulip;
DELETE FROM django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0583' AND '0587';
ALTER TABLE zerver_namedusergroup DROP COLUMN creator_id, DROP COLUMN date_created;
ALTER TABLE zerver_realmuserdefault DROP COLUMN allow_private_data_export;
ALTER TABLE zerver_userprofile DROP COLUMN allow_private_data_export;
ALTER TABLE zerver_customprofilefield DROP COLUMN editable_by_user;
DROP TABLE zerver_savedsnippet;

INSERT INTO zerver_customprofilefield (name, hint, "order", display_in_profile_summary, required, field_type, field_data, realm_id)
SELECT 'Historical profile field', '', 100, false, false, 1, '{}', id FROM zerver_realm WHERE string_id = '';
DELETE FROM zerver_realmauditlog WHERE event_type = 701;
INSERT INTO zerver_realmauditlog (realm_id, acting_user_id, event_type, event_time, backfilled, extra_data, modified_user_group_id)
SELECT named.realm_id, CASE WHEN named.name = 'role:fullmembers' THEN owner.id END,
    701, CASE WHEN named.name = 'role:fullmembers' THEN to_timestamp(1700000100) ELSE to_timestamp(1700000200) END,
    false, '{}', named.usergroup_ptr_id
FROM zerver_namedusergroup AS named JOIN zerver_realm AS realm ON realm.id = named.realm_id
JOIN LATERAL (
    SELECT id FROM zerver_userprofile
    WHERE realm_id = realm.id AND role = 100 AND is_active AND NOT is_bot ORDER BY id LIMIT 1
) AS owner ON true
WHERE realm.string_id = '' AND named.is_system_group AND named.name IN ('role:fullmembers', 'role:moderators');
COMMIT;
