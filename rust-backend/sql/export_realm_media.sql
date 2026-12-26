-- Describe the organization media selected for export.
WITH realm AS (
    SELECT id, icon_source, logo_source, night_logo_source
    FROM zulip.zerver_realm WHERE string_id = :'realm'
), avatars AS (
    SELECT r.id AS realm_id, u.id AS user_profile_id, u.avatar_version, u.realm_id AS owner_realm_id
    FROM realm r JOIN zulip.zerver_userprofile u ON u.realm_id = r.id
    WHERE u.avatar_source = 'U'
    UNION
    SELECT r.id, u.id, u.avatar_version, u.realm_id
    FROM realm r
    JOIN zulip.zerver_realm system ON system.string_id = :'system_bot_realm'
    JOIN zulip.zerver_userprofile u ON u.realm_id = system.id
    WHERE u.avatar_source = 'U' AND u.is_bot
        AND lower(u.email) IN ('notification-bot@zulip.com', 'emailgateway@zulip.com', 'welcome-bot@zulip.com')
)
SELECT marker, kind, body FROM (
    SELECT 0 AS marker, 'realm' AS kind, 0 AS id, (SELECT id::text FROM realm) AS body
    UNION ALL
    SELECT NULL, 'avatar', a.user_profile_id, to_json(a)::text FROM avatars a
    UNION ALL
    SELECT NULL, 'emoji', e.id, json_build_object(
        'realm_id', e.realm_id, 'author', e.author_id, 'file_name', e.file_name,
        'name', e.name, 'deactivated', e.deactivated
    )::text
    FROM zulip.zerver_realmemoji e JOIN realm r ON r.id = e.realm_id
    UNION ALL
    SELECT NULL, 'icons', r.id, to_json(r)::text FROM realm r
) AS output
ORDER BY marker NULLS LAST, kind COLLATE "C", id;
