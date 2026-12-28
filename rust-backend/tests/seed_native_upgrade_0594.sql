-- Apply only to a disposable database at 0598. Leave 0622 recorded.
BEGIN;
SET LOCAL search_path = pg_catalog, zulip;
DELETE FROM django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0595' AND '0598';
ALTER TABLE zerver_namedusergroup DROP COLUMN can_join_group_id;
DROP TABLE zerver_realmexport;
DELETE FROM zerver_realmauditlog WHERE event_type = 206;

WITH actor AS (
    SELECT id, realm_id FROM zerver_userprofile WHERE role = 100 AND is_active AND NOT is_bot ORDER BY id LIMIT 1
)
INSERT INTO zerver_realmauditlog (realm_id, acting_user_id, event_type, event_time, backfilled, extra_data)
SELECT actor.realm_id, CASE WHEN fixture.seq < 6 THEN actor.id END, 206,
    to_timestamp(1700000000 + fixture.seq), false, fixture.payload::jsonb
FROM actor CROSS JOIN (VALUES
    (1, '{}'),
    (2, '{"started_timestamp":1700000010}'),
    (3, '{"started_timestamp":1700000010,"export_path":"older-success.tar.gz"}'),
    (4, '{"started_timestamp":1700000010,"failed_timestamp":1700000020}'),
    (5, '{"started_timestamp":1700000010,"failed_timestamp":1700000020,"deleted_timestamp":1700000030,"export_path":"older-deleted.tar.gz"}'),
    (6, '{"export_path":"shell-export.tar.gz"}')
) AS fixture(seq, payload)
ORDER BY fixture.seq;
COMMIT;
