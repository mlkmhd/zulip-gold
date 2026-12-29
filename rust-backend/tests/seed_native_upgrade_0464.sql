DELETE FROM zulip.django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0465' AND '0468';
ALTER TABLE zulip.zerver_realmfilter DROP COLUMN "order";
ALTER TABLE zulip.zerver_realmauditlog RENAME COLUMN extra_data TO extra_data_json;
ALTER TABLE zulip.zerver_realmauditlog ADD COLUMN extra_data text;
INSERT INTO zulip.zerver_realmauditlog
    (realm_id, event_type, event_time, backfilled, extra_data, extra_data_json)
SELECT id, 121, statement_timestamp(), false, 'legacy text fixture', '{"legacy_notification_fixture":true}'
FROM zulip.zerver_realm WHERE string_id='';
INSERT INTO zulip.zerver_realmfilter (pattern, url_template, realm_id)
SELECT 'fixture-(?P<num>[0-9]+)', 'https://example.test/fixture/{num}', id
FROM zulip.zerver_realm WHERE string_id='';
INSERT INTO zulip.zerver_scheduledemail (realm_id, scheduled_timestamp, data, address, type)
SELECT realm.id, statement_timestamp(), jsonb_build_object('template_prefix', template, 'fixture', true)::text,
    email, kind
FROM zulip.zerver_realm AS realm CROSS JOIN (VALUES
    ('zerver/emails/followup_day1', 'day-one@example.test', 1),
    ('zerver/emails/followup_day2', 'day-two@example.test', 1),
    ('zerver/emails/followup_day1', 'other@example.test', 2)
) AS emails(template, email, kind)
WHERE realm.string_id='';
INSERT INTO zulip.zerver_scheduledmessagenotificationemail (trigger, scheduled_timestamp, message_id, user_profile_id)
SELECT 'private_message', statement_timestamp(), message.id, account.id
FROM zulip.zerver_message AS message JOIN zulip.zerver_userprofile AS account ON message.realm_id=account.realm_id
WHERE message.content='Native visible message' AND account.role=100
LIMIT 1;
