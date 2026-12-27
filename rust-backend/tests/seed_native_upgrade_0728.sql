-- Apply only to a disposable database at 0733.
BEGIN;
SET LOCAL search_path = pg_catalog, zulip;

ALTER TABLE zerver_stream DROP COLUMN can_delete_any_message_group_id;
DROP TABLE zerver_pushdevice;
DROP TABLE zerver_externalauthid;
DELETE FROM auth_permission WHERE content_type_id IN (
    SELECT id FROM django_content_type WHERE app_label = 'zerver' AND model = 'externalauthid'
);
DELETE FROM django_content_type WHERE app_label = 'zerver' AND model = 'externalauthid';

DELETE FROM django_migrations WHERE app = 'zerver'
AND substring(name FROM '^[0-9]{4}') BETWEEN '0729' AND '0733';
COMMIT;
