SELECT batch, kind, body FROM (
    SELECT 0 AS batch, 'realm' AS kind, 0 AS id, (SELECT id::text FROM realm) AS body
    UNION ALL
    SELECT NULL, 'zerver_onboardingusermessage', o.id, json_build_object(
        'id', o.id, 'realm', o.realm_id, 'message', o.message_id, 'flags_mask', o.flags
    )::text
    FROM zulip.zerver_onboardingusermessage AS o
    JOIN realm AS r ON r.id = o.realm_id
    JOIN messages AS m ON m.id = o.message_id
    UNION ALL
    SELECT NULL, 'zerver_realmauditlog', a.id, json_build_object(
        'id', a.id, 'realm', a.realm_id, 'event_time', extract(epoch FROM a.event_time),
        'backfilled', a.backfilled, 'extra_data', a.extra_data, 'event_type', a.event_type,
        'acting_user', CASE WHEN actor.realm_id = r.id THEN a.acting_user_id END,
        'modified_user', a.modified_user_id, 'modified_stream', a.modified_stream_id,
        'modified_user_group', a.modified_user_group_id,
        'modified_channel_folder', a.modified_channel_folder_id,
        'event_last_message_id', a.event_last_message_id, 'scrubbed', a.scrubbed
    )::text
    FROM zulip.zerver_realmauditlog AS a
    JOIN realm AS r ON r.id = a.realm_id
    LEFT JOIN zulip.zerver_userprofile AS actor ON actor.id = a.acting_user_id
    WHERE :'export_scope' = 'full' OR a.modified_user_id IS NULL OR a.event_type IN (301, 302, 303)
        OR (:'export_scope' = 'consent' AND a.modified_user_id IN (SELECT id FROM consenting))
    UNION ALL
    SELECT NULL, 'zerver_realmexport', e.id, json_build_object(
        'id', e.id, 'realm', e.realm_id, 'type', e.type,
        'status', CASE WHEN e.status = 3 THEN 6 ELSE e.status END,
        'date_requested', extract(epoch FROM e.date_requested),
        'date_started', extract(epoch FROM e.date_started),
        'date_succeeded', extract(epoch FROM e.date_succeeded),
        'date_failed', extract(epoch FROM e.date_failed),
        'date_deleted', extract(epoch FROM e.date_deleted),
        'acting_user', e.acting_user_id, 'sha256sum_hex', e.sha256sum_hex,
        'tarball_size_bytes', e.tarball_size_bytes, 'stats', e.stats
    )::text
    FROM zulip.zerver_realmexport AS e JOIN realm AS r ON r.id = e.realm_id
    UNION ALL
    SELECT NULL, 'zerver_userpresence', p.id, json_build_object(
        'id', p.id, 'realm', p.realm_id, 'user_profile', p.user_profile_id,
        'last_update_id', p.last_update_id,
        'last_connected_time', extract(epoch FROM p.last_connected_time),
        'last_active_time', extract(epoch FROM p.last_active_time)
    )::text
    FROM zulip.zerver_userpresence AS p
    JOIN realm AS r ON r.id = p.realm_id
    JOIN members AS u ON u.id = p.user_profile_id
) AS output
ORDER BY batch NULLS LAST, kind COLLATE "C", id;
