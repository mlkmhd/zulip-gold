-- Apply only to a disposable database at 0695.
BEGIN;
SET LOCAL search_path = pg_catalog, zulip;

DELETE FROM django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0690' AND '0695';
DELETE FROM django_migrations WHERE (app, name) IN (
    ('analytics', '0001_squashed_0021_alter_fillstate_id'),
    ('confirmation', '0001_squashed_0014_confirmation_confirmatio_content_80155a_idx'),
    ('corporate', '0001_squashed_0044_convert_ids_to_bigints'),
    ('phonenumber', '0001_squashed_0001_initial'),
    ('zerver', '0001_squashed_0569'),
    ('zilencer', '0001_squashed_0064_remotezulipserver_last_merge_base')
);
ALTER TABLE zerver_message DROP COLUMN is_channel_message;
ALTER TABLE zerver_archivedmessage DROP COLUMN is_channel_message;
CREATE INDEX zerver_message_realm_upper_subject ON zerver_message (realm_id, upper(subject), id DESC NULLS LAST);
CREATE INDEX zerver_message_realm_recipient_upper_subject
    ON zerver_message (realm_id, recipient_id, upper(subject), id DESC NULLS LAST);
CREATE INDEX zerver_message_realm_recipient_subject
    ON zerver_message (realm_id, recipient_id, subject, id DESC NULLS LAST);

DROP TABLE zilencer_remotepushdevice;
DELETE FROM auth_permission WHERE content_type_id IN (
    SELECT id FROM django_content_type WHERE app_label = 'zilencer' AND model = 'remotepushdevice');
DELETE FROM django_content_type WHERE app_label = 'zilencer' AND model = 'remotepushdevice';
DELETE FROM django_migrations WHERE app = 'zilencer'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0065' AND '0067';
DROP INDEX zilencer_remotepushdevicetoken_apns_server_user_id_kind_token,
    zilencer_remotepushdevicetoken_apns_server_uuid_kind_token,
    zilencer_remotepushdevicetoken_fcm_server_user_id_kind_token,
    zilencer_remotepushdevicetoken_fcm_server_uuid_kind_token;
ALTER TABLE zilencer_remotepushdevicetoken
    ADD CONSTRAINT fixture_legacy_user_id_unique UNIQUE (server_id, user_id, kind, token),
    ADD CONSTRAINT fixture_legacy_user_uuid_unique UNIQUE (server_id, user_uuid, kind, token);
INSERT INTO zilencer_remotepushdevicetoken (user_id, user_uuid, kind, token, last_updated, server_id)
SELECT fixtures.user_id, fixtures.user_uuid, fixtures.kind, fixtures.token, fixtures.last_updated, remote.id
FROM zilencer_remotezulipserver AS remote CROSS JOIN (VALUES
    (123, NULL::uuid, 1, 'LEGACY-APNS-ID', '2025-01-01 00:00:00+00'::timestamptz),
    (123, NULL::uuid, 1, 'legacy-apns-id', '2025-01-03 00:00:00+00'::timestamptz),
    (NULL, '00000000-0000-4000-8000-000000000001'::uuid, 1, 'LEGACY-APNS-UUID', '2025-01-01 00:00:00+00'::timestamptz),
    (NULL, '00000000-0000-4000-8000-000000000001'::uuid, 1, 'legacy-apns-uuid', '2025-01-03 00:00:00+00'::timestamptz),
    (123, NULL::uuid, 2, 'LEGACY-FCM', '2025-01-01 00:00:00+00'::timestamptz),
    (123, NULL::uuid, 2, 'legacy-fcm', '2025-01-03 00:00:00+00'::timestamptz)
) AS fixtures(user_id, user_uuid, kind, token, last_updated)
WHERE remote.hostname = 'remote-0772.example.test';

COMMIT;
