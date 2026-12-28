-- Apply only to a disposable database at 0622. Leave its image metadata backfill recorded.
BEGIN;
SET LOCAL search_path = pg_catalog, zulip;

DELETE FROM django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0617' AND '0621';
ALTER TABLE zerver_realm DROP COLUMN can_move_messages_between_topics_group_id,
    ADD COLUMN edit_topic_policy smallint NOT NULL DEFAULT 1;
ALTER TABLE zerver_realm ALTER COLUMN edit_topic_policy DROP DEFAULT;
UPDATE zerver_realm SET edit_topic_policy = 5 WHERE string_id = '';
UPDATE zerver_realm SET edit_topic_policy = 6 WHERE string_id = 'system-test';
UPDATE zerver_stream SET deactivated = true, name = 'abcdef0!DEACTIVATED:legacy topic archive'
WHERE name = 'phase6-0640-post-policy-3';
UPDATE zerver_stream SET deactivated = true, name = '!DEACTIVATED:GENERAL'
WHERE name = 'phase6-0640-post-policy-4';
COMMIT;
