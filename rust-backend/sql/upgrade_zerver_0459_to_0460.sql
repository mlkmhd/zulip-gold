UPDATE zulip.zerver_realmauditlog AS audit
SET extra_data_json = jsonb_build_object('1', extra_data, '2', NULL)
WHERE event_type = 124 AND extra_data_json = '{}' AND id BETWEEN
    (SELECT min(id) FROM zulip.zerver_realmauditlog WHERE extra_data IS NOT NULL) AND
    (SELECT max(id) FROM zulip.zerver_realmauditlog WHERE extra_data IS NOT NULL);

CREATE TEMP TABLE legacy_audit_updates ON COMMIT DROP AS
SELECT a.id, a.extra_data, a.extra_data_json AS existing,
    CASE WHEN literal.id IS NOT NULL THEN literal.value ELSE a.extra_data::jsonb END AS converted
FROM zulip.zerver_realmauditlog AS a
LEFT JOIN pg_temp.legacy_audit_literals AS literal ON literal.id = a.id AND literal.source = a.extra_data
WHERE a.extra_data IS NOT NULL AND a.extra_data_json->'inconsistent_old_extra_data' IS NULL
    AND (literal.id IS NOT NULL OR (a.event_type <> 124 AND NOT starts_with(a.extra_data, '{''')));

DO $audit$
BEGIN
    IF EXISTS (
        SELECT FROM zulip.zerver_realmauditlog AS audit
        WHERE starts_with(audit.extra_data, '{''') AND audit.event_type <> 209
        AND audit.extra_data_json->'inconsistent_old_extra_data' IS NULL
        AND NOT EXISTS (SELECT FROM pg_temp.legacy_audit_literals AS literal
            WHERE literal.id = audit.id AND literal.source = audit.extra_data)
    ) THEN
        RAISE EXCEPTION 'Legacy audit records changed while the upgrade was prepared';
    END IF;
    IF EXISTS (
        SELECT FROM pg_temp.legacy_audit_updates WHERE existing <> '{}' AND existing <> converted
        AND (jsonb_typeof(existing) <> 'object' OR jsonb_typeof(converted) <> 'object')
    ) THEN
        RAISE EXCEPTION 'Conflicting legacy audit values must be JSON objects';
    END IF;
END
$audit$;

UPDATE zulip.zerver_realmauditlog AS a
SET extra_data_json = CASE WHEN backfilled.existing <> '{}' AND backfilled.existing <> backfilled.converted
    THEN backfilled.converted || jsonb_build_object(
        'inconsistent_old_extra_data', backfilled.extra_data, 'inconsistent_old_extra_data_json', backfilled.existing)
    ELSE backfilled.converted END
FROM pg_temp.legacy_audit_updates AS backfilled WHERE backfilled.id = a.id;

INSERT INTO zulip.django_migrations (app, name, applied)
VALUES ('zerver', '0460_backfill_realmauditlog_extradata_to_json_field', clock_timestamp());
