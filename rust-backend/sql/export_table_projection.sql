, projected AS (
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
