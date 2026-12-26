-- Emit the realm marker, message batches and optionally attachments and related metadata.
-- Match export_partial_message_files and fetch_usermessages in zerver/lib/export.py.
WITH realm AS (
    SELECT id, string_id FROM zulip.zerver_realm WHERE string_id = :'realm'
), members AS MATERIALIZED (
    SELECT u.id, NOT u.is_mirror_dummy AND u.email_address_visibility <> 4 AS include_flags
    FROM zulip.zerver_userprofile AS u
    JOIN realm AS r ON u.realm_id = r.id
    WHERE u.email NOT IN (
        'notification-bot@zulip.com', 'emailgateway@zulip.com', 'welcome-bot@zulip.com'
    )
), senders AS (
    SELECT id FROM members
    UNION ALL
    SELECT u.id
    FROM zulip.zerver_userprofile AS u
    WHERE EXISTS (SELECT FROM realm WHERE string_id <> :'system_bot_realm')
      AND lower(u.email) IN (
          'notification-bot@zulip.com', 'emailgateway@zulip.com', 'welcome-bot@zulip.com'
      )
), messages AS MATERIALIZED (
    SELECT (row_number() OVER (ORDER BY m.id) - 1) / 1000 + 1 AS batch, m.id, m.sending_client_id
    FROM zulip.zerver_message AS m
    JOIN realm AS r ON r.id = m.realm_id
    JOIN zulip.zerver_recipient AS recipient ON recipient.id = m.recipient_id
    JOIN zulip.zerver_stream AS s ON s.id = recipient.type_id AND s.realm_id = r.id
    WHERE recipient.type = 2 AND NOT s.invite_only
      AND m.sender_id IN (SELECT id FROM senders)
)
SELECT batch, kind, body FROM (
    SELECT 0 AS batch, 'realm' AS kind, 0 AS id, NULL::text AS path, (SELECT id::text FROM realm) AS body
    UNION ALL
    SELECT batch, 'message', m.id, NULL, json_build_object(
        'id', m.id, 'sender', sender_id, 'recipient', recipient_id, 'realm', realm_id,
        'type', type, 'subject', subject, 'content', content, 'rendered_content', rendered_content,
        'rendered_content_version', rendered_content_version,
        'date_sent', extract(epoch FROM date_sent),
        'sending_client', m.sending_client_id,
        'last_edit_time', extract(epoch FROM last_edit_time), 'edit_history', edit_history,
        'has_attachment', has_attachment, 'has_image', has_image, 'has_link', has_link,
        'is_channel_message', is_channel_message, 'search_tsvector', search_tsvector::text
    )::text
    FROM messages JOIN zulip.zerver_message AS m USING (id)
    UNION ALL
    SELECT batch, 'usermessage', f.id, NULL, json_build_object(
        'id', f.id, 'user_profile', f.user_profile_id, 'flags_mask', f.flags, 'message', f.message_id
    )::text
    FROM messages AS m
    JOIN zulip.zerver_usermessage AS f ON f.message_id = m.id
    JOIN members AS u ON u.id = f.user_profile_id AND u.include_flags
    UNION ALL
    SELECT NULL, 'attachment', a.id, a.path_id, json_build_object(
        'id', a.id, 'file_name', a.file_name, 'path_id', a.path_id, 'owner', a.owner_id,
        'realm', a.realm_id, 'create_time', extract(epoch FROM a.create_time), 'size', a.size,
        'content_type', a.content_type, 'is_realm_public', a.is_realm_public,
        'is_web_public', a.is_web_public, 'messages', json_agg(m.id ORDER BY m.id),
        'scheduled_messages', '[]'::json
    )::text
    FROM messages AS m
    JOIN zulip.zerver_attachment_messages AS link ON link.message_id = m.id
    JOIN zulip.zerver_attachment AS a ON a.id = link.attachment_id
    JOIN realm AS r ON r.id = a.realm_id
    WHERE :'include_content'::boolean
    GROUP BY a.id
    UNION ALL
    SELECT NULL, 'zerver_client', c.id, NULL, json_build_object('id', c.id, 'name', c.name)::text
    FROM zulip.zerver_client AS c
    WHERE :'include_content'::boolean AND c.id IN (SELECT sending_client_id FROM messages)
    UNION ALL
    SELECT NULL, 'zerver_reaction', r.id, NULL, json_build_object(
        'id', r.id, 'user_profile', r.user_profile_id, 'emoji_name', r.emoji_name,
        'reaction_type', r.reaction_type, 'emoji_code', r.emoji_code, 'message', r.message_id
    )::text
    FROM messages AS m JOIN zulip.zerver_reaction AS r ON r.message_id = m.id
    WHERE :'include_content'::boolean
    UNION ALL
    SELECT NULL, 'zerver_submessage', s.id, NULL, json_build_object(
        'id', s.id, 'sender', s.sender_id, 'msg_type', s.msg_type, 'content', s.content,
        'message', s.message_id
    )::text
    FROM messages AS m JOIN zulip.zerver_submessage AS s ON s.message_id = m.id
    WHERE :'include_content'::boolean
) AS output
ORDER BY batch NULLS LAST, kind COLLATE "C", path, id;
