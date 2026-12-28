-- Apply only to a disposable database at 0569. Leave the image backport recorded.
BEGIN;
SET LOCAL search_path = pg_catalog, zulip;
DELETE FROM django_migrations WHERE app = 'zerver'
    AND (name = '0001_squashed_0569' OR substring(name FROM '^[0-9]{4}') BETWEEN '0559' AND '0569');
ALTER TABLE zerver_realm DROP COLUMN can_create_web_public_channel_group_id, DROP COLUMN can_delete_any_message_group_id,
    ADD COLUMN create_web_public_stream_policy smallint NOT NULL DEFAULT 6 CHECK (create_web_public_stream_policy >= 0);
ALTER TABLE zerver_realm ALTER COLUMN create_web_public_stream_policy DROP DEFAULT;
ALTER TABLE zerver_userprofile ADD COLUMN tutorial_status varchar(1) NOT NULL DEFAULT 'W';
ALTER TABLE zerver_userprofile ALTER COLUMN tutorial_status DROP DEFAULT;
UPDATE zerver_realm SET create_web_public_stream_policy = CASE string_id
    WHEN '' THEN 2 WHEN 'system-test' THEN 4 WHEN 'upgrade-0792-peer' THEN 7 ELSE 6 END;
UPDATE zerver_userprofile AS profile SET tutorial_status = 'F'
FROM zerver_realm AS realm WHERE realm.id = profile.realm_id AND realm.string_id = '' AND profile.role = 100;
DELETE FROM zerver_onboardingstep WHERE onboarding_step = 'narrow_to_dm_with_welcome_bot_new_user';

WITH monitoring AS MATERIALIZED (
    SELECT sender.id AS sender_id, receiver.id AS receiver_id, realm.id AS realm_id
    FROM zerver_realm AS realm JOIN zerver_userprofile AS sender ON sender.realm_id = realm.id
    JOIN zerver_userprofile AS receiver ON receiver.realm_id = realm.id
    WHERE realm.string_id = 'system-test' AND sender.delivery_email = 'nagios-send-bot@zulip.com'
        AND receiver.delivery_email = 'nagios-receive-bot@zulip.com'
), mailbox AS (
    INSERT INTO zerver_recipient (type, type_id)
    SELECT 1, receiver_id FROM monitoring RETURNING id, type_id
), recipient AS (
    UPDATE zerver_userprofile AS receiver SET recipient_id = mailbox.id
    FROM mailbox WHERE receiver.id = mailbox.type_id RETURNING receiver.id, receiver.recipient_id
), messages AS (
    INSERT INTO zerver_message (
        realm_id, sender_id, recipient_id, sending_client_id, subject, content, rendered_content,
        rendered_content_version, date_sent, has_attachment, has_image, has_link
    )
    SELECT monitoring.realm_id, monitoring.sender_id, recipient.recipient_id, client.id, '',
        'Legacy Nagios fixture', '<p>Legacy Nagios fixture</p>', 1, now(), true, false, false
    FROM monitoring JOIN recipient ON recipient.id = monitoring.receiver_id
    CROSS JOIN zerver_client AS client WHERE client.name = 'website'
    RETURNING id, sender_id, realm_id
), receipts AS (
    INSERT INTO zerver_usermessage (user_profile_id, message_id, flags)
    SELECT monitoring.receiver_id, messages.id, 0 FROM messages CROSS JOIN monitoring
), attachments AS (
    INSERT INTO zerver_attachment (file_name, path_id, create_time, size, owner_id, realm_id)
    SELECT 'nagios.txt', 'legacy-nagios-fixture/nagios.txt', now(), 12, sender_id, realm_id FROM messages
    RETURNING id
)
INSERT INTO zerver_attachment_messages (attachment_id, message_id)
SELECT attachments.id, messages.id FROM attachments CROSS JOIN messages;

INSERT INTO zerver_message (
    realm_id, sender_id, recipient_id, sending_client_id, subject, content, rendered_content,
    rendered_content_version, date_sent, has_attachment, has_image, has_link
)
SELECT realm.id, sender.id, channel.recipient_id, client.id, 'Migration fixture', 'Unrelated monitoring message',
    '<p>Unrelated monitoring message</p>', 1, now(), false, false, false
FROM zerver_userprofile AS sender JOIN zerver_realm AS bot_realm ON bot_realm.id = sender.realm_id
CROSS JOIN zerver_realm AS realm JOIN zerver_stream AS channel ON channel.realm_id = realm.id
CROSS JOIN zerver_client AS client
WHERE bot_realm.string_id = 'system-test' AND sender.delivery_email = 'nagios-send-bot@zulip.com'
    AND realm.string_id = '' AND channel.name = 'general' AND client.name = 'website';
COMMIT;
