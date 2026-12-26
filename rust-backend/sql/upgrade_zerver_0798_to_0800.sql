LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

DO $upgrade$
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations
        WHERE app = 'zerver' AND name IN (
            '0800_cleanup_case_mismatched_legacy_apns_tokens',
            '0803_delete_orphan_recipients_and_huddles',
            '0812_delete_inaccessible_user_topics'
        )
    ) THEN
        RETURN;
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations
        WHERE app = 'zerver' AND name = '0798_remove_userprofile_recipient_and_personal_recipients'
    ) THEN
        RAISE EXCEPTION 'Missing prerequisite zerver migration 0798_remove_userprofile_recipient_and_personal_recipients';
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations
        WHERE app = 'zerver' AND name = '0799_remove_realm_emoji_from_audit_log_extra_data'
    ) THEN
        UPDATE zulip.zerver_realmauditlog
        SET extra_data = extra_data - 'realm_emoji'
        WHERE event_type IN (226, 227) AND extra_data ? 'realm_emoji';
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0799_remove_realm_emoji_from_audit_log_extra_data', clock_timestamp());
    END IF;

    -- APNs tokens use hexadecimal text. C collation keeps case conversion
    -- independent of the database locale. Token IDs use the first eight
    -- digest bytes as a signed big-endian integer.
    DELETE FROM zulip.zerver_pushdevicetoken AS legacy
    WHERE legacy.kind = 1 AND EXISTS (
        SELECT
        FROM (
            VALUES (legacy.token), (lower(legacy.token COLLATE "C")), (upper(legacy.token COLLATE "C"))
        ) AS candidate(token)
        JOIN zulip.zerver_device AS device
          ON device.user_id = legacy.user_id AND device.push_token_kind = 'apns'
         AND device.push_token_id = (
             'x' || left(encode(sha256(convert_to(candidate.token, 'UTF8')), 'hex'), 16)
         )::bit(64)::bigint
    );
    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0800_cleanup_case_mismatched_legacy_apns_tokens', clock_timestamp());
END
$upgrade$;
