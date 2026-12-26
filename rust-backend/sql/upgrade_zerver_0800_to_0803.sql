LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

DO $upgrade$
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name IN (
            '0803_delete_orphan_recipients_and_huddles', '0812_delete_inaccessible_user_topics'
        )
    ) THEN
        RETURN;
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations
        WHERE app = 'zerver' AND name = '0800_cleanup_case_mismatched_legacy_apns_tokens'
    ) THEN
        RAISE EXCEPTION 'Missing prerequisite zerver migration 0800_cleanup_case_mismatched_legacy_apns_tokens';
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations
        WHERE app = 'zerver' AND name = '0801_realmexport_backfill_export_from_prior_server_status'
    ) THEN
        UPDATE zulip.zerver_realmexport SET status = 6
        WHERE status = 3 AND export_path IS NULL AND acting_user_id IS NOT NULL;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0801_realmexport_backfill_export_from_prior_server_status', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations
        WHERE app = 'zerver' AND name = '0802_realmexport_restore_command_line_export_status'
    ) THEN
        -- Earlier versions of 0801 also changed command-line export records.
        UPDATE zulip.zerver_realmexport SET status = 3
        WHERE status = 6 AND acting_user_id IS NULL;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0802_realmexport_restore_command_line_export_status', clock_timestamp());
    END IF;

    CREATE TEMP TABLE zulip_orphan_recipients ON COMMIT DROP AS
    SELECT recipient.id, recipient.type, recipient.type_id
    FROM zulip.zerver_recipient AS recipient
    WHERE (recipient.type = 2 AND NOT EXISTS (
        SELECT FROM zulip.zerver_stream AS stream WHERE stream.id = recipient.type_id
    )) OR (recipient.type = 3 AND NOT EXISTS (
        SELECT FROM zulip.zerver_subscription AS subscription
        JOIN zulip.zerver_userprofile AS profile ON profile.id = subscription.user_profile_id
        WHERE subscription.recipient_id = recipient.id AND profile.delivery_email NOT IN (
            'notification-bot@zulip.com', 'welcome-bot@zulip.com', 'emailgateway@zulip.com'
        )
    ));

    CALL pg_temp.zulip_delete_orphan_recipients();

    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0803_delete_orphan_recipients_and_huddles', clock_timestamp());
END
$upgrade$;
