-- Apply only to a disposable database at 0679.
BEGIN;
SET LOCAL search_path = pg_catalog, zulip;

DELETE FROM django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0672' AND '0679';
ALTER TABLE zerver_stream DROP COLUMN can_subscribe_group_id;
ALTER TABLE zerver_realm DROP COLUMN message_edit_history_visibility_policy,
    ADD COLUMN allow_edit_history boolean NOT NULL DEFAULT true;
UPDATE zerver_realm SET allow_edit_history = false WHERE string_id = '';
DROP INDEX zerver_message_edit_history_id;

WITH bot AS (
    SELECT profile.id, realm.id AS realm_id FROM zerver_userprofile AS profile JOIN zerver_realm AS realm
        ON realm.id = profile.realm_id
    WHERE realm.string_id = 'system-test' AND profile.email = 'notification-bot@zulip.com'
), target AS (SELECT id FROM zerver_realm WHERE string_id = ''), inserted AS (
    INSERT INTO zerver_attachment (file_name, path_id, create_time, size, owner_id, realm_id)
    SELECT fixture.file_name, fixture.path_id, clock_timestamp(), 1, bot.id, bot.realm_id
    FROM bot CROSS JOIN target CROSS JOIN LATERAL (VALUES
        ('0672-linked-live.txt', bot.realm_id::text || '/legacy/0672-live.txt'),
        ('0672-unlinked-path.txt', '0' || target.id::text || '/legacy/0672-path.txt'),
        ('0672-unknown-path.txt', '900000000000000000000/legacy/0672-unknown.txt')
    ) AS fixture(file_name, path_id) RETURNING id, file_name
)
INSERT INTO zerver_attachment_messages (attachment_id, message_id)
SELECT inserted.id, message.id FROM inserted CROSS JOIN zerver_message AS message
WHERE inserted.file_name = '0672-linked-live.txt' AND message.content = 'Preserve channel topic';

WITH inserted AS (
    INSERT INTO zerver_archivedattachment (file_name, path_id, create_time, size, owner_id, realm_id)
    SELECT '0672-linked-archive.txt', realm.id::text || '/legacy/0672-archive.txt', clock_timestamp(), 1,
        profile.id, realm.id
    FROM zerver_userprofile AS profile JOIN zerver_realm AS realm ON realm.id = profile.realm_id
    WHERE realm.string_id = 'system-test' AND profile.email = 'notification-bot@zulip.com'
    RETURNING id
)
INSERT INTO zerver_archivedattachment_messages (archivedattachment_id, archivedmessage_id)
SELECT inserted.id, message.id FROM inserted CROSS JOIN zerver_archivedmessage AS message
WHERE message.content = 'Preserve channel topic';

COMMIT;
