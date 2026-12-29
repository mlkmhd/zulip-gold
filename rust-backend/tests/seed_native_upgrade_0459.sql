DELETE FROM zulip.django_migrations WHERE app = 'zerver'
    AND name = '0460_backfill_realmauditlog_extradata_to_json_field';
UPDATE zulip.zerver_realmauditlog SET extra_data = extra_data_json::text;
INSERT INTO zulip.zerver_realmauditlog
    (realm_id, event_type, event_time, backfilled, extra_data, extra_data_json)
SELECT realm.id, fixture.event, statement_timestamp(), false, fixture.legacy, fixture.existing::jsonb
FROM zulip.zerver_realm AS realm CROSS JOIN (VALUES
    (121, '{"fixture_kind":"plain-json","value":7}', '{}'),
    (121, $literal${'fixture_kind': 'python-literal', 'tuple': (1, None, True), 'delta': -17}$literal$, '{}'),
    (121, $literal${'fixture_kind': 'conflict', 'flag': True}$literal$, '{"flag":false}'),
    (124, 'Former Fixture Name', '{}'),
    (209, $literal${'ignored': Decimal('5.5')}$literal$, '{"fixture_kind":"existing-discount"}')
) AS fixture(event, legacy, existing)
WHERE realm.string_id='';
