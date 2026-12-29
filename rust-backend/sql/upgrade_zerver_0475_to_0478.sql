LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

DO $upgrade$
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name <> '0517_resort_edit_history'
        AND (name IN ('0001_squashed_0569', '0501_mark_introduce_zulip_view_modals_as_read')
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0478' AND '0500'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0502' AND '0575'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0577' AND '0621'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0623' AND '0638'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0640' AND '0822')
    ) THEN
        RETURN;
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0475_realm_jitsi_server_url'
    ) THEN
        RAISE EXCEPTION 'Missing prerequisite zerver migration 0475_realm_jitsi_server_url';
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0476_realmuserdefault_automatically_follow_topics_policy_and_more'
    ) THEN
        ALTER TABLE zulip.zerver_realmuserdefault
            ADD COLUMN automatically_follow_topics_policy smallint
                CHECK (automatically_follow_topics_policy >= 0),
            ADD COLUMN automatically_unmute_topics_in_muted_streams_policy smallint
                CHECK (automatically_unmute_topics_in_muted_streams_policy >= 0);
        ALTER TABLE zulip.zerver_userprofile
            ADD COLUMN automatically_follow_topics_policy smallint
                CHECK (automatically_follow_topics_policy >= 0),
            ADD COLUMN automatically_unmute_topics_in_muted_streams_policy smallint
                CHECK (automatically_unmute_topics_in_muted_streams_policy >= 0);
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0476_realmuserdefault_automatically_follow_topics_policy_and_more', clock_timestamp());
    END IF;

    INSERT INTO zulip.django_migrations (app, name, applied)
    SELECT 'zerver', '0477_alter_realmuserdefault_automatically_follow_topics_policy_and_more', clock_timestamp()
    WHERE NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0477_alter_realmuserdefault_automatically_follow_topics_policy_and_more'
    );

    ALTER TABLE zulip.zerver_realm ADD COLUMN enable_guest_user_indicator boolean NOT NULL DEFAULT true;
    ALTER TABLE zulip.zerver_realm ALTER COLUMN enable_guest_user_indicator DROP DEFAULT;
    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0478_realm_enable_guest_user_indicator', clock_timestamp());
END
$upgrade$;
