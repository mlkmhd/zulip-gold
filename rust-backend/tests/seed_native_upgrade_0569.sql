-- Apply only to a disposable database at 0577.
BEGIN;
SET LOCAL search_path = pg_catalog, zulip;
DELETE FROM django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0570' AND '0577';
ALTER TABLE zerver_namedusergroup DROP COLUMN can_manage_group_id;
ALTER TABLE zerver_huddle DROP COLUMN group_size;
COMMIT;
