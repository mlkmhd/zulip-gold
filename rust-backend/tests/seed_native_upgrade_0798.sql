-- Apply only to a disposable database at 0800 before testing data upgrades.
BEGIN;
SET LOCAL search_path = pg_catalog, zulip;
DO $seed$
DECLARE
    owner zerver_userprofile;
    other_user integer;
BEGIN
    SELECT * INTO STRICT owner FROM zerver_userprofile
    WHERE role = 100 AND is_active AND NOT is_bot ORDER BY id LIMIT 1;
    SELECT id INTO STRICT other_user FROM zerver_userprofile
    WHERE id <> owner.id ORDER BY id LIMIT 1;

    INSERT INTO zerver_realmauditlog (realm_id, event_type, event_time, backfilled, extra_data)
    VALUES
        (owner.realm_id, 226, now(), false,
         '{"upgrade_0798":"added","realm_emoji":{"old":7},"added_emoji":8}'),
        (owner.realm_id, 227, now(), false,
         '{"upgrade_0798":"removed","realm_emoji":{"old":7},"deactivated_emoji":7}'),
        (owner.realm_id, 230, now(), false,
         '{"upgrade_0798":"unrelated","realm_emoji":{"old":7}}');

    INSERT INTO zerver_pushdevicetoken (kind, token, last_updated, user_id, ios_app_id)
    SELECT kind, token, now(), owner.id, 'native.upgrade.0798'
    FROM (VALUES (1, 'aAbB10'), (1, 'aBcD10'), (1, 'aBcD20'), (1, 'aBcD30'),
                 (1, 'aBcD40'), (1, 'aBcD50'), (1, 'aBcD60'), (2, 'aBcD70')) AS fixture(kind, token);

    -- IDs for the exact form, lowercase and uppercase, another user,
    -- non-APNs registration, pending registration, and a legacy FCM token.
    INSERT INTO zerver_device (user_id, push_token_kind, push_token_id, pending_push_token_id)
    VALUES (owner.id, 'apns', 6860016140922449963, NULL),
           (owner.id, 'apns', -8463192635970529079, NULL),
           (owner.id, 'apns', -8178713094106879276, NULL),
           (other_user, 'apns', 6792877355485133161, NULL),
           (owner.id, 'fcm', -2512101435235651037, NULL),
           (owner.id, 'apns', NULL, -5448358524285705321),
           (owner.id, 'apns', -1096231780959343235, NULL);

    DELETE FROM django_migrations WHERE app = 'zerver'
    AND name IN ('0799_remove_realm_emoji_from_audit_log_extra_data',
                 '0800_cleanup_case_mismatched_legacy_apns_tokens');
END
$seed$;
COMMIT;
