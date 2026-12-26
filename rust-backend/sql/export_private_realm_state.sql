SELECT batch, kind, body FROM (
    SELECT 0 AS batch, 'realm' AS kind, 0 AS id, (SELECT id::text FROM realm) AS body
    UNION ALL
    SELECT NULL, 'zerver_alertword', a.id, json_build_object(
        'id', a.id, 'word', a.word, 'user_profile', a.user_profile_id, 'realm', a.realm_id
    )::text
    FROM zulip.zerver_alertword a JOIN private_profiles p ON p.id = a.user_profile_id
    JOIN realm r ON r.id = a.realm_id
    UNION ALL
    SELECT NULL, 'zerver_botconfigdata', a.id, json_build_object(
        'id', a.id, 'key', a.key, 'value', a.value, 'bot_profile', a.bot_profile_id
    )::text
    FROM zulip.zerver_botconfigdata a JOIN private_profiles p ON p.id = a.bot_profile_id
    UNION ALL
    SELECT NULL, 'zerver_botstoragedata', a.id, json_build_object(
        'id', a.id, 'key', a.key, 'value', a.value, 'bot_profile', a.bot_profile_id
    )::text
    FROM zulip.zerver_botstoragedata a JOIN private_profiles p ON p.id = a.bot_profile_id
    UNION ALL
    SELECT NULL, 'zerver_externalauthid', a.id, json_build_object(
        'id', a.id, 'realm', a.realm_id, 'user', a.user_id,
        'date_created', extract(epoch FROM a.date_created),
        'external_auth_method_name', a.external_auth_method_name, 'external_auth_id', a.external_auth_id
    )::text
    FROM zulip.zerver_externalauthid a JOIN private_profiles p ON p.id = a.user_id
    JOIN realm r ON r.id = a.realm_id
    UNION ALL
    SELECT NULL, 'zerver_muteduser', a.id, json_build_object(
        'id', a.id, 'user_profile', a.user_profile_id, 'muted_user', a.muted_user_id,
        'date_muted', extract(epoch FROM a.date_muted)
    )::text
    FROM zulip.zerver_muteduser a JOIN private_profiles p ON p.id = a.user_profile_id
    JOIN exported_profiles target ON target.id = a.muted_user_id
    UNION ALL
    SELECT NULL, 'zerver_navigationview', a.id, json_build_object(
        'id', a.id, 'user', a.user_id, 'fragment', a.fragment, 'is_pinned', a.is_pinned, 'name', a.name
    )::text
    FROM zulip.zerver_navigationview a JOIN private_profiles p ON p.id = a.user_id
    UNION ALL
    SELECT NULL, 'zerver_onboardingstep', a.id, json_build_object(
        'id', a.id, 'user', a.user_id, 'onboarding_step', a.onboarding_step,
        'timestamp', extract(epoch FROM a.timestamp)
    )::text
    FROM zulip.zerver_onboardingstep a JOIN private_profiles p ON p.id = a.user_id
    UNION ALL
    SELECT NULL, 'zerver_savedsnippet', a.id, json_build_object(
        'id', a.id, 'user_profile', a.user_profile_id, 'realm', a.realm_id,
        'title', a.title, 'content', a.content, 'date_created', extract(epoch FROM a.date_created)
    )::text
    FROM zulip.zerver_savedsnippet a JOIN private_profiles p ON p.id = a.user_profile_id
    JOIN realm r ON r.id = a.realm_id
    UNION ALL
    SELECT NULL, 'zerver_scheduledmessage', a.id, json_build_object(
        'id', a.id, 'realm', a.realm_id, 'recipient', a.recipient_id, 'sender', a.sender_id,
        'sending_client', a.sending_client_id, 'stream', a.stream_id, 'subject', a.subject,
        'content', a.content, 'rendered_content', a.rendered_content,
        'scheduled_timestamp', extract(epoch FROM a.scheduled_timestamp),
        'request_timestamp', extract(epoch FROM a.request_timestamp),
        'read_by_sender', a.read_by_sender, 'delivered', a.delivered, 'has_attachment', a.has_attachment,
        'failed', a.failed, 'failure_message', a.failure_message, 'delivery_type', a.delivery_type,
        'delivered_message', delivered.id, 'reminder_target_message', reminder.id, 'reminder_note', a.reminder_note
    )::text
    FROM zulip.zerver_scheduledmessage a JOIN scheduled ON scheduled.id = a.id
    LEFT JOIN messages delivered ON delivered.id = a.delivered_message_id
    LEFT JOIN messages reminder ON reminder.id = a.reminder_target_message_id
    UNION ALL
    SELECT NULL, 'zerver_service', a.id, json_build_object(
        'id', a.id, 'name', a.name, 'base_url', a.base_url, 'interface', a.interface, 'user_profile', a.user_profile_id
    )::text
    FROM zulip.zerver_service a JOIN private_profiles p ON p.id = a.user_profile_id
    UNION ALL
    SELECT NULL, 'zerver_useractivity', a.id, json_build_object(
        'id', a.id, 'query', a.query, 'count', a.count, 'client', a.client_id,
        'user_profile', a.user_profile_id, 'last_visit', extract(epoch FROM a.last_visit)
    )::text
    FROM zulip.zerver_useractivity a JOIN private_profiles p ON p.id = a.user_profile_id
    UNION ALL
    SELECT NULL, 'zerver_useractivityinterval', a.id, json_build_object(
        'id', a.id, 'user_profile', a.user_profile_id, 'start', extract(epoch FROM a.start), 'end', extract(epoch FROM a."end")
    )::text
    FROM zulip.zerver_useractivityinterval a JOIN private_profiles p ON p.id = a.user_profile_id
    UNION ALL
    SELECT NULL, 'zerver_userstatus', a.id, json_build_object(
        'id', a.id, 'user_profile', a.user_profile_id, 'client', a.client_id,
        'timestamp', extract(epoch FROM a.timestamp), 'status_text', a.status_text,
        'reaction_type', a.reaction_type, 'emoji_name', a.emoji_name, 'emoji_code', a.emoji_code
    )::text
    FROM zulip.zerver_userstatus a JOIN private_profiles p ON p.id = a.user_profile_id
    UNION ALL
    SELECT NULL, 'zerver_usertopic', a.id, json_build_object(
        'id', a.id, 'user_profile', a.user_profile_id, 'recipient', a.recipient_id, 'stream', a.stream_id,
        'topic_name', a.topic_name, 'last_updated', extract(epoch FROM a.last_updated), 'visibility_policy', a.visibility_policy
    )::text
    FROM zulip.zerver_usertopic a JOIN private_profiles p ON p.id = a.user_profile_id
    JOIN zulip.zerver_stream s ON s.id = a.stream_id JOIN realm r ON r.id = s.realm_id
) AS output
ORDER BY batch NULLS LAST, kind COLLATE "C", id;
