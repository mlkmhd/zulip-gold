LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

DO $upgrade$
DECLARE
    old_token_constraint name;
    redact_content text;
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND substring(name FROM '^[0-9]{4}') BETWEEN '0743' AND '0822'
    ) THEN
        RETURN;
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0739_alter_realm_can_set_delete_message_policy_group'
    ) THEN
        RAISE EXCEPTION 'Missing prerequisite zerver migration 0739_alter_realm_can_set_delete_message_policy_group';
    END IF;

    redact_content := current_setting('zulip.legacy_push_notification_redact_content');
    IF redact_content NOT IN ('true', 'false') THEN
        RAISE EXCEPTION 'Set ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT to the legacy PUSH_NOTIFICATION_REDACT_CONTENT value (true or false)';
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0740_pushdevicetoken_apns_case_insensitive'
    ) THEN
        WITH duplicates AS (
            SELECT user_id, lower(token) AS token, min(id) AS kept_id, max(last_updated) AS last_updated
            FROM zulip.zerver_pushdevicetoken WHERE kind = 1
            GROUP BY user_id, lower(token) HAVING count(*) > 1
        ), retained AS (
            UPDATE zulip.zerver_pushdevicetoken AS token
            SET last_updated = duplicates.last_updated
            FROM duplicates WHERE token.id = duplicates.kept_id
            RETURNING token.id
        )
        DELETE FROM zulip.zerver_pushdevicetoken AS token
        USING duplicates JOIN retained ON retained.id = duplicates.kept_id
        WHERE token.kind = 1 AND token.user_id = duplicates.user_id
            AND lower(token.token) = duplicates.token AND token.id <> duplicates.kept_id;

        CREATE UNIQUE INDEX zerver_pushdevicetoken_apns_user_kind_token
            ON zulip.zerver_pushdevicetoken (user_id, kind, lower(token)) WHERE kind = 1;
        CREATE UNIQUE INDEX zerver_pushdevicetoken_fcm_user_kind_token
            ON zulip.zerver_pushdevicetoken (user_id, kind, token) WHERE kind = 2;
        SELECT conname INTO STRICT old_token_constraint
        FROM pg_catalog.pg_constraint
        WHERE conrelid = 'zulip.zerver_pushdevicetoken'::regclass AND contype = 'u'
            AND conkey = ARRAY[
                (SELECT attnum FROM pg_catalog.pg_attribute
                 WHERE attrelid = conrelid AND attname = 'user_id'),
                (SELECT attnum FROM pg_catalog.pg_attribute
                 WHERE attrelid = conrelid AND attname = 'kind'),
                (SELECT attnum FROM pg_catalog.pg_attribute
                 WHERE attrelid = conrelid AND attname = 'token')
            ];
        EXECUTE format('ALTER TABLE zulip.zerver_pushdevicetoken DROP CONSTRAINT %I', old_token_constraint);
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0740_pushdevicetoken_apns_case_insensitive', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0741_pushdevice_zerver_pushdevice_user_bouncer_device_id_idx'
    ) THEN
        CREATE INDEX zerver_pushdevice_user_bouncer_device_id_idx
            ON zulip.zerver_pushdevice (user_id, bouncer_device_id) WHERE bouncer_device_id IS NOT NULL;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0741_pushdevice_zerver_pushdevice_user_bouncer_device_id_idx', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0742_usermessage_zerver_usermessage_is_private_unread_message_id'
    ) THEN
        CREATE INDEX zerver_usermessage_is_private_unread_message_id
            ON zulip.zerver_usermessage (user_profile_id, message_id)
            WHERE (flags & 2048::bigint) <> 0 AND (flags & 1::bigint) = 0;
        ANALYZE zulip.zerver_usermessage;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0742_usermessage_zerver_usermessage_is_private_unread_message_id', clock_timestamp());
    END IF;

    ALTER TABLE zulip.zerver_realm
        ADD COLUMN require_e2ee_push_notifications boolean DEFAULT false NOT NULL;
    IF redact_content = 'true' THEN
        UPDATE zulip.zerver_realm SET require_e2ee_push_notifications = true;
        SET CONSTRAINTS ALL IMMEDIATE;
        SET CONSTRAINTS ALL DEFERRED;
    END IF;
    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0743_realm_require_e2ee_push_notifications', clock_timestamp());
END
$upgrade$;
