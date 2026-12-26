WITH distinct_emoji AS (
    SELECT DISTINCT log.realm_id, entry.value AS data
    FROM zulip.zerver_realmauditlog AS log
    CROSS JOIN LATERAL jsonb_each(log.extra_data->'realm_emoji') AS entry
    WHERE log.event_type = 226
), missing_emoji AS (
    SELECT (emoji.data->>'id')::integer AS id, emoji.realm_id, emoji.data
    FROM distinct_emoji AS emoji
    WHERE NOT EXISTS (
        SELECT FROM zulip.zerver_realmemoji AS existing
        WHERE existing.id = (emoji.data->>'id')::integer
        OR (existing.realm_id = emoji.realm_id AND existing.name = emoji.data->>'name')
    )
)
SELECT emoji.id, emoji.realm_id, emoji.data->>'name' AS name,
       substring(emoji.data->>'source_url' FROM '[^/]*$') AS file_name,
       jsonb_typeof(emoji.data->'still_url') <> 'null' AS is_animated,
       (emoji.data->>'deactivated')::boolean AS deactivated,
       (
           SELECT owner.id FROM zulip.zerver_userprofile AS owner
           WHERE owner.realm_id = emoji.realm_id AND owner.role = 100 AND NOT owner.is_bot
           ORDER BY owner.is_active DESC, owner.id
           LIMIT 1
       ) AS author_id
FROM missing_emoji AS emoji
