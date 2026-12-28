-- Apply only to a disposable database at 0616. Leave 0622 recorded.
BEGIN;
SET LOCAL search_path = pg_catalog, zulip;
DELETE FROM django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0611' AND '0616';
ALTER TABLE zerver_realm DROP COLUMN can_move_messages_between_channels_group_id,
    ADD COLUMN move_messages_between_streams_policy smallint NOT NULL DEFAULT 1;
ALTER TABLE zerver_realm ALTER COLUMN move_messages_between_streams_policy DROP DEFAULT;
UPDATE zerver_realm SET move_messages_between_streams_policy = 2 WHERE string_id = '';
UPDATE zerver_realm SET move_messages_between_streams_policy = 6 WHERE string_id = 'system-test';
ALTER TABLE zerver_userprofile DROP COLUMN can_change_user_emails;
UPDATE zerver_userprofile SET avatar_source = 'G'
WHERE email IN ('emailgateway@zulip.com', 'notification-bot@zulip.com', 'welcome-bot@zulip.com');
UPDATE zerver_userprofile SET email = 'custom-welcome@example.test', delivery_email = 'custom-welcome@example.test'
WHERE email = 'welcome-bot@zulip.com';
COMMIT;
