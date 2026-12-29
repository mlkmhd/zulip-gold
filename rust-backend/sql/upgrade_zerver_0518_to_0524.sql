LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

DO $upgrade$
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND (name = '0001_squashed_0569'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0524' AND '0575'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0577' AND '0621'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0623' AND '0638'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0640' AND '0822')
    ) THEN
        RETURN;
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0518_merge'
    ) THEN
        RAISE EXCEPTION 'Missing prerequisite zerver migration 0518_merge';
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0519_archivetransaction_restored_timestamp'
    ) THEN
        ALTER TABLE zulip.zerver_archivetransaction ADD COLUMN restored_timestamp timestamptz;
        CREATE INDEX zerver_archivetransaction_restored_timestamp_7bf02066
            ON zulip.zerver_archivetransaction (restored_timestamp);
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0519_archivetransaction_restored_timestamp', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0520_attachment_zerver_attachment_realm_create_time'
    ) THEN
        CREATE INDEX IF NOT EXISTS zerver_attachment_realm_create_time
            ON zulip.zerver_attachment (realm_id, create_time);
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0520_attachment_zerver_attachment_realm_create_time', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0521_multiuseinvite_include_realm_default_subscriptions_and_more'
    ) THEN
        ALTER TABLE zulip.zerver_multiuseinvite ADD COLUMN include_realm_default_subscriptions boolean;
        ALTER TABLE zulip.zerver_preregistrationuser ADD COLUMN include_realm_default_subscriptions boolean;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0521_multiuseinvite_include_realm_default_subscriptions_and_more', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0522_set_include_realm_default_subscriptions_for_existing_objects'
    ) THEN
        UPDATE zulip.zerver_preregistrationuser AS preregistration
        SET include_realm_default_subscriptions =
            preregistration.referred_by_id IS NULL AND preregistration.multiuse_invite_id IS NULL
            AND NOT EXISTS (
                SELECT FROM zulip.zerver_preregistrationuser_streams AS subscription
                WHERE subscription.preregistrationuser_id = preregistration.id
            )
        WHERE preregistration.include_realm_default_subscriptions IS NULL;
        UPDATE zulip.zerver_multiuseinvite SET include_realm_default_subscriptions = false
        WHERE include_realm_default_subscriptions IS NULL;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0522_set_include_realm_default_subscriptions_for_existing_objects', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0523_alter_multiuseinvite_subscribe_to_default_streams_and_more'
    ) THEN
        SET CONSTRAINTS ALL IMMEDIATE;
        SET CONSTRAINTS ALL DEFERRED;
        ALTER TABLE zulip.zerver_multiuseinvite ALTER COLUMN include_realm_default_subscriptions SET NOT NULL;
        ALTER TABLE zulip.zerver_preregistrationuser ALTER COLUMN include_realm_default_subscriptions SET NOT NULL;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0523_alter_multiuseinvite_subscribe_to_default_streams_and_more', clock_timestamp());
    END IF;

    ALTER TABLE zulip.zerver_userprofile DROP COLUMN onboarding_steps;
    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0524_remove_userprofile_onboarding_steps', clock_timestamp());
END
$upgrade$;
