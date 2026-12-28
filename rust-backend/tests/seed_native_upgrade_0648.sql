-- Apply only to a disposable database at 0659.
BEGIN;
SET LOCAL search_path = pg_catalog, zulip;

DELETE FROM django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0649' AND '0659';
ALTER TABLE zerver_stream DROP COLUMN can_add_subscribers_group_id;
ALTER TABLE zerver_realm DROP COLUMN can_add_subscribers_group_id, DROP COLUMN can_create_bots_group_id,
    DROP COLUMN can_create_write_only_bots_group_id, ADD COLUMN invite_to_stream_policy smallint NOT NULL DEFAULT 1,
    ADD COLUMN bot_creation_policy smallint NOT NULL DEFAULT 1;
UPDATE zerver_realm SET invite_to_stream_policy = 4, bot_creation_policy = 2 WHERE string_id = '';
UPDATE zerver_realm SET invite_to_stream_policy = 3, bot_creation_policy = 3 WHERE string_id = 'system-test';

COMMIT;
