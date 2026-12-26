LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

DO $upgrade$
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name IN (
            '0798_remove_userprofile_recipient_and_personal_recipients',
            '0800_cleanup_case_mismatched_legacy_apns_tokens',
            '0803_delete_orphan_recipients_and_huddles',
            '0812_delete_inaccessible_user_topics'
        )
    ) THEN
        RETURN;
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations
        WHERE app = 'zerver' AND name = '0797_userprofile_is_deleted'
    ) THEN
        RAISE EXCEPTION 'Missing prerequisite zerver migration 0797_userprofile_is_deleted';
    END IF;

    CALL pg_temp.zulip_convert_personal_recipients();

    ALTER TABLE zulip.zerver_userprofile DROP COLUMN IF EXISTS recipient_id;

    CREATE TEMP TABLE zulip_orphan_recipients ON COMMIT DROP AS
    SELECT recipient.id, recipient.type, recipient.type_id
    FROM zulip.zerver_recipient AS recipient
    WHERE recipient.type = 1 AND NOT EXISTS (
        SELECT FROM zulip.zerver_userprofile WHERE id = recipient.type_id
    );
    CALL pg_temp.zulip_delete_orphan_recipients();

    DELETE FROM zulip.zerver_subscription AS subscription
    USING zulip.zerver_recipient AS recipient
    WHERE recipient.type = 1 AND subscription.recipient_id = recipient.id;
    DELETE FROM zulip.zerver_recipient WHERE type = 1;
    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0798_remove_userprofile_recipient_and_personal_recipients', clock_timestamp());
END
$upgrade$;
