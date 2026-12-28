-- Apply only to a disposable database at 0606. Leave 0622 recorded.
BEGIN;
SET LOCAL search_path = pg_catalog, zulip;
DELETE FROM django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0603' AND '0606';
ALTER TABLE zerver_realm DROP COLUMN can_add_custom_emoji_group_id,
    ADD COLUMN add_custom_emoji_policy smallint NOT NULL DEFAULT 1;
ALTER TABLE zerver_realm ALTER COLUMN add_custom_emoji_policy DROP DEFAULT;
UPDATE zerver_realm SET add_custom_emoji_policy = 2 WHERE string_id = '';
UPDATE zerver_realm SET add_custom_emoji_policy = 4 WHERE string_id = 'system-test';
COMMIT;
