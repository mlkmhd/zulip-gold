-- Apply only to a disposable database at 0743.
BEGIN;
SET LOCAL search_path = pg_catalog, zulip;

ALTER TABLE zerver_realm DROP COLUMN require_e2ee_push_notifications;
DROP INDEX zerver_usermessage_is_private_unread_message_id;
DROP INDEX zerver_pushdevice_user_bouncer_device_id_idx;
DROP INDEX zerver_pushdevicetoken_apns_user_kind_token;
DROP INDEX zerver_pushdevicetoken_fcm_user_kind_token;
ALTER TABLE zerver_pushdevicetoken ADD UNIQUE (user_id, kind, token);

INSERT INTO zerver_pushdevicetoken (user_id, kind, token, last_updated)
SELECT owner.id, fixture.kind, fixture.token, fixture.last_updated
FROM (SELECT id FROM zerver_userprofile WHERE role = 100 ORDER BY id LIMIT 1) AS owner
CROSS JOIN (VALUES
    (1, 1, 'A739', TIMESTAMPTZ '2025-07-26 10:00:00+00'),
    (2, 1, 'a739', TIMESTAMPTZ '2025-07-27 11:00:00+00'),
    (3, 2, 'F739', TIMESTAMPTZ '2025-07-26 10:00:00+00'),
    (4, 2, 'f739', TIMESTAMPTZ '2025-07-27 11:00:00+00')
) AS fixture(position, kind, token, last_updated)
ORDER BY fixture.position;

DELETE FROM django_migrations WHERE app = 'zerver'
AND substring(name FROM '^[0-9]{4}') BETWEEN '0740' AND '0743';
COMMIT;
