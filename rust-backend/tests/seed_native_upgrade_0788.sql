-- Apply only to a disposable database at 0791 before testing data upgrades.
BEGIN;
SET LOCAL search_path = pg_catalog, zulip;
ALTER TABLE zerver_preregistrationuser
    DROP COLUMN external_auth_id,
    DROP COLUMN external_auth_method_name;
INSERT INTO zerver_preregistrationuser
    (email, full_name_validated, notify_referrer_on_join, invited_at, realm_creation, password_required,
     status, invited_as, include_realm_default_subscriptions, is_realm_importer, realm_id)
SELECT 'upgrade-0788-invite@example.test', false, false, now(), false, true, 0, 400, true, false, realm_id
FROM zerver_userprofile WHERE role = 100 AND is_active AND NOT is_bot ORDER BY id LIMIT 1;

CREATE INDEX fixture_0788_live_profile ON zerver_usermessage (user_profile_id);
CREATE INDEX fixture_0788_archived_profile ON zerver_archivedusermessage (user_profile_id);
CREATE INDEX fixture_0788_live_pair ON zerver_usermessage (user_profile_id, message_id);
CREATE INDEX fixture_0788_archived_pair ON zerver_archivedusermessage (user_profile_id, message_id);

DELETE FROM django_migrations WHERE app = 'zerver'
AND substring(name FROM '^[0-9]{4}') BETWEEN '0789' AND '0791';
COMMIT;
