LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

DO $upgrade$
BEGIN
    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zilencer'
    ) OR EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zilencer' AND name = '0071_remoterealm_communities_directory_fields'
    ) THEN
        RETURN;
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations
        WHERE app = 'zilencer' AND name = '0068_add_remotepushdevice_token_id_and_more'
    ) THEN
        IF NOT EXISTS (
            SELECT FROM zulip.django_migrations
            WHERE app = 'zilencer' AND name = '0067_remotepushdevicetoken_apns_case_insensitive'
        ) THEN
            RAISE EXCEPTION 'Missing prerequisite zilencer migration 0067_remotepushdevicetoken_apns_case_insensitive';
        END IF;

        ALTER TABLE zulip.zilencer_remotepushdevice
            DROP CONSTRAINT unique_remote_push_device_push_account_id_token,
            ADD COLUMN token_id bigint NOT NULL,
            ADD CONSTRAINT unique_remote_push_device_token_id_realm_remote_realm
                UNIQUE (token_id, realm_id, remote_realm_id);
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zilencer', '0068_add_remotepushdevice_token_id_and_more', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations
        WHERE app = 'zilencer' AND name = '0069_remove_remotepushdevice_push_account_id'
    ) THEN
        ALTER TABLE zulip.zilencer_remotepushdevice DROP COLUMN push_account_id;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zilencer', '0069_remove_remotepushdevice_push_account_id', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zilencer'
        AND name = '0070_remove_remoterealmauditlog_zilencer_remoterealmauditlog_synced_billing_events_and_more'
    ) THEN
        DROP INDEX zulip.zilencer_remoterealmauditlog_synced_billing_events;
        CREATE INDEX zilencer_remoterealmauditlog_synced_billing_events
            ON zulip.zilencer_remoterealmauditlog (remote_realm_id, id)
            WHERE event_type IN (101, 102, 103, 104, 105, 201, 202, 229, 725);
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zilencer', '0070_remove_remoterealmauditlog_zilencer_remoterealmauditlog_synced_billing_events_and_more',
                clock_timestamp());
    END IF;

    ALTER TABLE zulip.zilencer_remoterealm
        ADD COLUMN description text DEFAULT '' NOT NULL,
        ADD COLUMN first_advertised_datetime timestamptz,
        ADD COLUMN emails_restricted_to_domains boolean DEFAULT false NOT NULL,
        ADD COLUMN has_web_public_streams boolean DEFAULT false NOT NULL,
        ADD COLUMN icon_url text DEFAULT '' NOT NULL,
        ADD COLUMN invite_required boolean DEFAULT true NOT NULL,
        ADD COLUMN is_demo_organization boolean DEFAULT false NOT NULL,
        ADD COLUMN last_reachable_datetime timestamptz,
        ADD COLUMN communities_directory_listing_requested boolean DEFAULT false NOT NULL;
    ALTER TABLE zulip.zilencer_remoterealm
        ALTER COLUMN description DROP DEFAULT,
        ALTER COLUMN emails_restricted_to_domains DROP DEFAULT,
        ALTER COLUMN has_web_public_streams DROP DEFAULT,
        ALTER COLUMN icon_url DROP DEFAULT,
        ALTER COLUMN invite_required DROP DEFAULT,
        ALTER COLUMN is_demo_organization DROP DEFAULT,
        ALTER COLUMN communities_directory_listing_requested DROP DEFAULT;
    CREATE INDEX zilencer_remoterealm_communities_directory_list_a1f2d6b1
        ON zulip.zilencer_remoterealm (communities_directory_listing_requested);
    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zilencer', '0071_remoterealm_communities_directory_fields', clock_timestamp());
END
$upgrade$;
