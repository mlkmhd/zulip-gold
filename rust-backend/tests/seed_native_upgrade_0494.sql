DELETE FROM zulip.django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0495' AND '0497';
ALTER TABLE zulip.zerver_scheduledmessage DROP COLUMN read_by_sender;

INSERT INTO zulip.zerver_client (name) VALUES ('website'), ('Historical fixture integration') ON CONFLICT (name) DO NOTHING;
WITH context AS (
    SELECT account.id AS sender, account.recipient_id AS self_recipient, realm.id AS realm,
        channel.recipient_id AS channel_recipient
    FROM zulip.zerver_userprofile AS account
    JOIN zulip.zerver_realm AS realm ON realm.id=account.realm_id
    JOIN zulip.zerver_stream AS channel ON channel.realm_id=realm.id AND channel.name='general'
    WHERE realm.string_id='' AND lower(account.delivery_email::text)='owner@example.test'
)
INSERT INTO zulip.zerver_scheduledmessage (subject, content, rendered_content, scheduled_timestamp,
    delivered, has_attachment, failed, delivery_type, realm_id, recipient_id, sender_id, sending_client_id)
SELECT 'Historical read status', fixture.content, '<p>Fixture</p>', '2032-02-01 01:00:00+00',
    false, false, false, 1, context.realm,
    CASE WHEN fixture.personal THEN context.self_recipient ELSE context.channel_recipient END,
    context.sender, client.id
FROM context CROSS JOIN (VALUES
    ('Website scheduled to channel', 'website', false),
    ('Website scheduled to self', 'website', true),
    ('Integration scheduled to channel', 'Historical fixture integration', false)
) AS fixture(content, client, personal)
JOIN zulip.zerver_client AS client ON client.name=fixture.client;

UPDATE zulip.zerver_message SET
    edit_history = '[{"timestamp":1,"prev_content":"First"},{"timestamp":2,"prev_content":"Second"}]',
    last_edit_time = CASE WHEN id=1 THEN '2024-02-15 00:00:00+00'::timestamptz
        ELSE '2024-02-13 00:00:00+00'::timestamptz END
WHERE id IN (1, 2);
