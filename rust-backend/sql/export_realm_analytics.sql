-- Match export_analytics_tables in zerver/lib/export.py.
WITH realm AS (
    SELECT id FROM zulip.zerver_realm WHERE string_id = :'realm'
)
SELECT marker, table_name, body FROM (
    SELECT 0 AS marker, 'realm' AS table_name, 0 AS id, (SELECT id::text FROM realm) AS body
    UNION ALL
    SELECT NULL, 'analytics_realmcount', a.id, json_build_object(
        'id', a.id, 'realm', a.realm_id, 'property', a.property, 'subgroup', a.subgroup,
        'end_time', extract(epoch FROM a.end_time), 'value', a.value
    )::text
    FROM zulip.analytics_realmcount AS a JOIN realm AS r ON r.id = a.realm_id
    UNION ALL
    SELECT NULL, 'analytics_streamcount', a.id, json_build_object(
        'id', a.id, 'realm', a.realm_id, 'stream', a.stream_id, 'property', a.property,
        'subgroup', a.subgroup, 'end_time', extract(epoch FROM a.end_time), 'value', a.value
    )::text
    FROM zulip.analytics_streamcount AS a JOIN realm AS r ON r.id = a.realm_id
    UNION ALL
    SELECT NULL, 'analytics_usercount', a.id, json_build_object(
        'id', a.id, 'realm', a.realm_id, 'user', a.user_id, 'property', a.property,
        'subgroup', a.subgroup, 'end_time', extract(epoch FROM a.end_time), 'value', a.value
    )::text
    FROM zulip.analytics_usercount AS a JOIN realm AS r ON r.id = a.realm_id
) AS output
ORDER BY marker NULLS LAST, table_name COLLATE "C", id;
