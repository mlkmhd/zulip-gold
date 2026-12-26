-- Emit message batches, flags, and optionally attachments and related metadata.
, attachment_links AS (
    SELECT link.attachment_id, m.id AS message_id, NULL::bigint AS scheduled_id
    FROM messages AS m JOIN zulip.zerver_attachment_messages AS link ON link.message_id = m.id
    WHERE :'include_content'::boolean
    UNION ALL
    SELECT link.attachment_id, NULL::bigint, s.id
    FROM scheduled s JOIN zulip.zerver_attachment_scheduled_messages link ON link.scheduledmessage_id = s.id
    WHERE :'include_content'::boolean
), exported_clients AS (
    SELECT sending_client_id AS id FROM messages
    UNION
    SELECT sending_client_id FROM scheduled
    UNION
    SELECT a.client_id FROM zulip.zerver_useractivity a JOIN private_profiles p ON p.id = a.user_profile_id
    WHERE :'include_scheduled'::boolean
    UNION
    SELECT a.client_id FROM zulip.zerver_userstatus a JOIN private_profiles p ON p.id = a.user_profile_id
    WHERE :'include_scheduled'::boolean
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
        'is_web_public', a.is_web_public, 'messages', coalesce(json_agg(link.message_id ORDER BY link.message_id)
            FILTER (WHERE link.message_id IS NOT NULL), '[]'::json),
        'scheduled_messages', coalesce(json_agg(link.scheduled_id ORDER BY link.scheduled_id)
            FILTER (WHERE link.scheduled_id IS NOT NULL), '[]'::json)
    )::text
    FROM attachment_links AS link
    JOIN zulip.zerver_attachment AS a ON a.id = link.attachment_id
    JOIN realm AS r ON r.id = a.realm_id
    GROUP BY a.id
    UNION ALL
    SELECT NULL, 'zerver_client', c.id, NULL, json_build_object('id', c.id, 'name', c.name)::text
    FROM zulip.zerver_client AS c
    WHERE :'include_content'::boolean AND c.id IN (SELECT id FROM exported_clients)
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
