-- Apply only to a disposable database at 0762.
BEGIN;
SET LOCAL search_path = pg_catalog, zulip;

ALTER TABLE zerver_realmuserdefault DROP COLUMN web_inbox_show_channel_folders;
ALTER TABLE zerver_userprofile DROP COLUMN web_inbox_show_channel_folders, DROP COLUMN is_imported_stub;
ALTER TABLE zerver_preregistrationuser DROP COLUMN is_realm_importer;
ALTER TABLE zerver_realm DROP COLUMN send_channel_events_messages, DROP COLUMN owner_full_content_access;
ALTER TABLE zerver_pushdevice DROP COLUMN push_key, ADD COLUMN push_public_key text DEFAULT 'legacy-fixture' NOT NULL;
ALTER TABLE zerver_pushdevice ALTER COLUMN push_public_key DROP DEFAULT;

INSERT INTO zerver_preregistrationuser
    (email, full_name_validated, notify_referrer_on_join, invited_at, realm_creation, password_required,
     status, invited_as, include_realm_default_subscriptions, realm_id)
SELECT 'phase6-invite@example.test', false, false, now(), false, true, 0, 400, true, id
FROM zerver_realm ORDER BY id LIMIT 1;

DELETE FROM django_migrations WHERE app = 'zerver'
AND substring(name FROM '^[0-9]{4}') BETWEEN '0757' AND '0762';
COMMIT;
