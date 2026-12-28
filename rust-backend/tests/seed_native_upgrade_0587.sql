-- Apply only to a disposable database at 0594. Leave 0622 recorded.
BEGIN;
SET LOCAL search_path = pg_catalog, zulip;
DELETE FROM django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0588' AND '0594';
ALTER TABLE zerver_realm DROP COLUMN can_create_groups_id, DROP COLUMN can_manage_all_groups_id,
    ADD COLUMN user_group_edit_policy smallint NOT NULL DEFAULT 1 CHECK (user_group_edit_policy >= 0);
ALTER TABLE zerver_realm ALTER COLUMN user_group_edit_policy DROP DEFAULT;
UPDATE zerver_realm SET user_group_edit_policy = CASE string_id
    WHEN '' THEN 3 WHEN 'system-test' THEN 4 WHEN 'upgrade-0792-peer' THEN 2 ELSE 1 END;
COMMIT;
