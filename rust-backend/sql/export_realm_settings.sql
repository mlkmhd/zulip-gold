-- Emit the organization and channel settings in the Django export field
-- format. Project an explicit field manifest so newly added columns do not
-- become part of the archive without review.
WITH realm AS MATERIALIZED (
    SELECT * FROM zulip.zerver_realm WHERE string_id = :'realm'
), channels AS MATERIALIZED (
    SELECT s.* FROM zulip.zerver_stream AS s JOIN realm AS r ON r.id = s.realm_id
), groups AS MATERIALIZED (
    SELECT g.* FROM zulip.zerver_usergroup AS g JOIN realm AS r ON r.id = g.realm_id
), records(table_name, id, fields) AS (
    SELECT 'zerver_channelfolder', f.id, to_jsonb(f)
    FROM zulip.zerver_channelfolder AS f JOIN realm AS r ON r.id = f.realm_id
    UNION ALL
    SELECT 'zerver_customprofilefield', f.id, to_jsonb(f)
    FROM zulip.zerver_customprofilefield AS f JOIN realm AS r ON r.id = f.realm_id
    UNION ALL
    SELECT 'zerver_defaultstream', d.id, to_jsonb(d)
    FROM zulip.zerver_defaultstream AS d JOIN realm AS r ON r.id = d.realm_id
    UNION ALL
    SELECT 'zerver_groupgroupmembership', m.id, to_jsonb(m)
    FROM zulip.zerver_groupgroupmembership AS m JOIN groups AS g ON g.id = m.supergroup_id
    UNION ALL
    SELECT 'zerver_namedusergroup', g.usergroup_ptr_id,
        to_jsonb(g) || jsonb_build_object('id', g.usergroup_ptr_id)
    FROM zulip.zerver_namedusergroup AS g JOIN realm AS r ON r.id = g.realm_id
    UNION ALL
    SELECT 'zerver_presencesequence', p.id, to_jsonb(p)
    FROM zulip.zerver_presencesequence AS p JOIN realm AS r ON r.id = p.realm_id
    UNION ALL
    SELECT 'zerver_realm', r.id, to_jsonb(r) FROM realm AS r
    UNION ALL
    SELECT 'zerver_realmauthenticationmethod', a.id, to_jsonb(a)
    FROM zulip.zerver_realmauthenticationmethod AS a JOIN realm AS r ON r.id = a.realm_id
    UNION ALL
    SELECT 'zerver_realmdomain', d.id, to_jsonb(d)
    FROM zulip.zerver_realmdomain AS d JOIN realm AS r ON r.id = d.realm_id
    UNION ALL
    SELECT 'zerver_realmemoji', e.id, to_jsonb(e)
    FROM zulip.zerver_realmemoji AS e JOIN realm AS r ON r.id = e.realm_id
    UNION ALL
    SELECT 'zerver_realmfilter', f.id, to_jsonb(f)
    FROM zulip.zerver_realmfilter AS f JOIN realm AS r ON r.id = f.realm_id
    UNION ALL
    SELECT 'zerver_realmplayground', p.id, to_jsonb(p)
    FROM zulip.zerver_realmplayground AS p JOIN realm AS r ON r.id = p.realm_id
    UNION ALL
    SELECT 'zerver_realmuserdefault', d.id, to_jsonb(d)
    FROM zulip.zerver_realmuserdefault AS d JOIN realm AS r ON r.id = d.realm_id
    UNION ALL
    SELECT 'zerver_recipient', r.id, to_jsonb(r)
    FROM zulip.zerver_recipient AS r JOIN channels AS c ON c.id = r.type_id
    WHERE r.type = 2
    UNION ALL
    SELECT 'zerver_stream', c.id, to_jsonb(c) FROM channels AS c
    UNION ALL
    SELECT 'zerver_usergroup', g.id, to_jsonb(g) FROM groups AS g
    UNION ALL
    SELECT 'zerver_usergroupmembership', m.id, to_jsonb(m)
    FROM zulip.zerver_usergroupmembership AS m JOIN groups AS g ON g.id = m.user_group_id
), definitions AS MATERIALIZED (
    SELECT entry.key AS table_name, entry.value AS spec
    FROM jsonb_each(:'settings_fields'::jsonb) AS entry
), projected AS (
    SELECT record.table_name, record.id, export.body
    FROM records AS record
    JOIN definitions AS definition USING (table_name)
    CROSS JOIN LATERAL (
        SELECT CASE WHEN count(*) = jsonb_array_length(definition.spec->'include')
            + (SELECT count(*) FROM jsonb_object_keys(definition.spec->'rename'))
            THEN jsonb_object_agg(
                COALESCE(definition.spec->'rename'->>field.key, field.key),
                CASE WHEN definition.spec->'timestamps' ? field.key
                    THEN to_jsonb(extract(epoch FROM (field.value #>> '{}')::timestamptz))
                    ELSE field.value
                END
            )::text
        END AS body
        FROM jsonb_each(record.fields) AS field
        WHERE definition.spec->'include' ? field.key OR definition.spec->'rename' ? field.key
    ) AS export
)
SELECT marker, table_name, body FROM (
    SELECT 0 AS marker, 'realm' AS table_name, 0 AS id, (SELECT id::text FROM realm) AS body
    UNION ALL
    SELECT NULL, table_name, id, body FROM projected
) AS output
ORDER BY marker NULLS LAST, table_name COLLATE "C", id;
