-- Apply only to a disposable database at 0697.
BEGIN;
SET LOCAL search_path = pg_catalog, zulip;

DELETE FROM django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0696' AND '0697';

UPDATE zerver_message SET subject = '(No Topic)', edit_history = '[{"previous_entry":true}]'
WHERE content = 'Preserve channel topic';
UPDATE zerver_archivedmessage SET subject = '(NO TOPIC)' WHERE content = 'Preserve channel topic';
UPDATE zerver_scheduledmessage SET subject = '(no topic)' WHERE content = 'Preserve channel topic';

INSERT INTO zerver_usertopic (user_profile_id, stream_id, recipient_id, topic_name, last_updated, visibility_policy)
SELECT message.sender_id, stream.id, stream.recipient_id, '(no topic)', '2025-01-01 10:00:00+00', 3
FROM zerver_message AS message JOIN zerver_stream AS stream ON stream.recipient_id = message.recipient_id
WHERE message.content = 'Preserve channel topic';

-- A second channel already has a distinct empty topic.
WITH source AS (
    SELECT message.*, other.recipient_id AS other_recipient_id
    FROM zerver_message AS message
    JOIN LATERAL (SELECT recipient_id FROM zerver_stream WHERE realm_id = message.realm_id
        AND recipient_id <> message.recipient_id ORDER BY id LIMIT 1) AS other ON true
    WHERE message.content = 'Preserve channel topic'
)
INSERT INTO zerver_message
SELECT (jsonb_populate_record(NULL::zerver_message, to_jsonb(source) || jsonb_build_object(
    'id', nextval(pg_get_serial_sequence('zulip.zerver_message', 'id')),
    'recipient_id', source.other_recipient_id, 'subject', fixtures.subject,
    'content', fixtures.content, 'edit_history', NULL
))).*
FROM source CROSS JOIN (VALUES ('', 'Distinct empty topic'),
    ('(no topic)', 'Preserve distinct legacy topic')) AS fixtures(subject, content);

COMMIT;
