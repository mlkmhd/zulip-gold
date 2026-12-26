-- Apply only to a disposable database at 0770.
BEGIN;
SET LOCAL search_path = pg_catalog, zulip;

UPDATE zerver_realmauditlog AS log
SET extra_data = jsonb_set(log.extra_data, '{realm_emoji}', jsonb_build_object('old', jsonb_build_object(
    'id', emoji.id, 'name', emoji.name, 'source_url', 'existing.png', 'deactivated', false, 'still_url', NULL)))
FROM zerver_realmemoji AS emoji
WHERE log.event_type = 226 AND log.extra_data ? 'upgrade_0798'
    AND emoji.name = 'active-owner-0771' AND emoji.realm_id = log.realm_id;

WITH selected AS (
    SELECT id, realm_id, name FROM zerver_realmemoji WHERE name = 'active-owner-0771'
), examples AS (
    SELECT selected.realm_id, jsonb_build_object(
        'id', 769001, 'name', 'recovered-0769', 'source_url', '/user_avatars/1/emoji/images/recovered.gif',
        'deactivated', true, 'still_url', '/user_avatars/1/emoji/images/still/recovered.png') AS payload
    FROM selected
    UNION ALL
    SELECT realm_id, jsonb_build_object(
        'id', id, 'name', 'already-present-id-0769', 'source_url', 'other.gif',
        'deactivated', false, 'still_url', NULL) FROM selected
    UNION ALL
    SELECT realm_id, jsonb_build_object(
        'id', 769003, 'name', name, 'source_url', 'other.png',
        'deactivated', false, 'still_url', NULL) FROM selected
    UNION ALL
    SELECT realm_id, jsonb_build_object(
        'id', 769004, 'name', 'recovered-inactive-0769', 'source_url', 'fallback.png',
        'deactivated', false, 'still_url', NULL)
    FROM zerver_realmemoji WHERE name = 'inactive-owner-0771'
)
INSERT INTO zerver_realmauditlog (realm_id, event_type, event_time, backfilled, extra_data)
SELECT realm_id, 226, now(), false, jsonb_build_object('realm_emoji', jsonb_build_object('added', payload))
FROM examples;

INSERT INTO zerver_realmauditlog (realm_id, event_type, event_time, backfilled, extra_data)
SELECT realm_id, 226, now(), false, extra_data FROM zerver_realmauditlog
WHERE extra_data->'realm_emoji'->'added'->>'name' = 'recovered-0769';

DELETE FROM django_migrations WHERE app = 'zerver' AND name = '0770_recreate_missing_realmemoji';
COMMIT;
