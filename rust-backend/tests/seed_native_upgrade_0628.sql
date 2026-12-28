-- Apply only to a disposable database at 0631.
BEGIN;
SET LOCAL search_path = pg_catalog, zulip;

DELETE FROM django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0629' AND '0631';
DROP TABLE zerver_channelemailaddress, zerver_multiuseinvite_groups, zerver_preregistrationuser_groups;
ALTER TABLE zerver_stream DROP COLUMN is_recently_active, ADD COLUMN email_token varchar(32);
UPDATE zerver_stream SET email_token = lpad(id::text, 32, '0');
ALTER TABLE zerver_stream ALTER COLUMN email_token SET NOT NULL, ADD UNIQUE (email_token);
COMMIT;
