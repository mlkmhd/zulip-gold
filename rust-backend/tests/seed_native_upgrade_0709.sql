-- Apply only to a disposable database at 0716.
BEGIN;
SET LOCAL search_path = pg_catalog, zulip;

ALTER TABLE zerver_realm DROP COLUMN can_set_topics_policy_group_id, DROP COLUMN topics_policy,
    ADD COLUMN mandatory_topics boolean DEFAULT false NOT NULL;
ALTER TABLE zerver_realm ALTER COLUMN mandatory_topics DROP DEFAULT;
UPDATE zerver_realm SET mandatory_topics = true WHERE string_id = '';

DELETE FROM django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0710' AND '0716';
COMMIT;
