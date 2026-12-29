-- Extend a disposable private archive fixture with pending messages and member settings.
BEGIN;
SET LOCAL search_path = pg_catalog, zulip;
INSERT INTO zerver_client (name) VALUES ('scheduled-archive-fixture');
WITH scope AS (
    SELECT r.id AS realm_id, u.id AS user_id, channel.recipient_id, channel.id AS stream_id, client.id AS client_id,
        CASE WHEN u.role = 100 THEN 'scheduled-owner.txt' ELSE 'scheduled-peer.txt' END AS filename
    FROM zerver_realm r
    JOIN zerver_userprofile u ON u.realm_id = r.id AND u.is_active
    JOIN zerver_stream channel ON channel.realm_id = r.id AND channel.name = 'general'
    JOIN zerver_client client ON client.name = 'scheduled-archive-fixture'
    WHERE r.string_id = ''
), scheduled AS (
    INSERT INTO zerver_scheduledmessage (subject, content, rendered_content, scheduled_timestamp,
        read_by_sender, delivered, has_attachment, failed, delivery_type,
        realm_id, recipient_id, sender_id, sending_client_id, stream_id, request_timestamp)
    SELECT 'scheduled fixture', filename || ' /user_uploads/' || realm_id || '/scoped-fixture/' || filename,
        '<p><a href="/user_uploads/' || realm_id || '/scoped-fixture/' || filename || '">' || filename
        || '</a> <span class="user-mention" data-user-id="' || user_id || '">Author</span></p>',
        now() + interval '30 days',
        true, false, true, false, 1, realm_id, recipient_id, user_id, client_id, stream_id, now()
    FROM scope RETURNING id, content
), attachment AS (
    INSERT INTO zerver_attachment (file_name, path_id, create_time, size, content_type, owner_id, realm_id)
    SELECT filename, realm_id || '/scoped-fixture/' || filename, now(), octet_length(filename),
        'text/plain', user_id, realm_id FROM scope
    RETURNING id, file_name
)
INSERT INTO zerver_attachment_scheduled_messages (attachment_id, scheduledmessage_id)
SELECT attachment.id, scheduled.id FROM attachment JOIN scheduled ON split_part(scheduled.content, ' ', 1) = attachment.file_name;
INSERT INTO zerver_alertword (word, user_profile_id, realm_id)
SELECT CASE WHEN u.role = 100 THEN 'owner-alert-fixture' ELSE 'peer-alert-fixture' END, u.id, r.id
FROM zerver_realm r JOIN zerver_userprofile u ON u.realm_id = r.id AND u.is_active
WHERE r.string_id = '';
COMMIT;
