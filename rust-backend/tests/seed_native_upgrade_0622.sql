-- Apply only to a disposable database at 0628.
BEGIN;
SET LOCAL search_path = pg_catalog, zulip;

DELETE FROM django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0623' AND '0628';
ALTER TABLE zerver_realmexport ALTER COLUMN tarball_size_bytes TYPE integer;
INSERT INTO zerver_realmexport (realm_id, type, status, date_requested, export_path, tarball_size_bytes)
SELECT id, 1, 0, clock_timestamp(), 'phase6-0622-package', 2147483647 FROM zerver_realm WHERE string_id = '';
ALTER TABLE zerver_realm DROP COLUMN can_invite_users_group_id, ADD COLUMN invite_to_realm_policy smallint NOT NULL DEFAULT 1;
ALTER TABLE zerver_realm ALTER COLUMN invite_to_realm_policy DROP DEFAULT;
UPDATE zerver_realm SET invite_to_realm_policy = 6 WHERE string_id = '';
UPDATE zerver_realm SET invite_to_realm_policy = 4 WHERE string_id = 'system-test';
COMMIT;
