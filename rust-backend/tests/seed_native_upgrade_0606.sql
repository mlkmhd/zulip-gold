-- Apply only to a disposable database at 0610. Leave 0622 recorded.
BEGIN;
SET LOCAL search_path = pg_catalog, zulip;
DELETE FROM django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0607' AND '0610';
ALTER TABLE zerver_namedusergroup DROP COLUMN can_leave_group_id;
DELETE FROM zerver_onboardingstep WHERE onboarding_step = 'intro_resolve_topic';
DELETE FROM zerver_useractivity WHERE query = 'update_message_backend';

WITH accounts AS (
    SELECT id FROM zerver_userprofile WHERE is_active AND NOT is_bot ORDER BY id LIMIT 2
), client AS (
    SELECT id FROM zerver_client ORDER BY id LIMIT 1
)
INSERT INTO zerver_useractivity (user_profile_id, client_id, query, count, last_visit)
SELECT accounts.id, client.id, 'update_message_backend', 1, now() FROM accounts CROSS JOIN client;

INSERT INTO zerver_onboardingstep (user_id, onboarding_step, timestamp)
SELECT user_profile_id, 'intro_resolve_topic', '2024-10-14 08:00:00+00'::timestamptz
FROM zerver_useractivity WHERE query = 'update_message_backend' ORDER BY user_profile_id LIMIT 1;
COMMIT;
