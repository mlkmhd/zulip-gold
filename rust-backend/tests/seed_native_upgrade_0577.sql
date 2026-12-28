-- Apply only to a disposable database at 0582. Leave 0622 recorded.
BEGIN;
SET LOCAL search_path = pg_catalog, zulip;
DELETE FROM django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0578' AND '0582';
ALTER TABLE zerver_namedusergroup DROP COLUMN deactivated;
ALTER TABLE zerver_realm DROP COLUMN can_delete_own_message_group_id,
    ADD COLUMN delete_own_message_policy smallint NOT NULL DEFAULT 1 CHECK (delete_own_message_policy >= 0);
ALTER TABLE zerver_realm ALTER COLUMN delete_own_message_policy DROP DEFAULT;
UPDATE zerver_realm SET delete_own_message_policy = CASE string_id
    WHEN '' THEN 5 WHEN 'system-test' THEN 3 WHEN 'upgrade-0792-peer' THEN 2 ELSE 1 END;
COMMIT;
