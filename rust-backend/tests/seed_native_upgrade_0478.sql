DELETE FROM zulip.django_migrations WHERE app='zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0479' AND '0480';
ALTER TABLE zulip.zerver_realm DROP COLUMN uuid, DROP COLUMN uuid_owner_secret;
