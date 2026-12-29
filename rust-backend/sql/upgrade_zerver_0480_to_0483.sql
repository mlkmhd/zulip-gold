LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

DO $upgrade$
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name <> '0517_resort_edit_history'
        AND (name IN ('0001_squashed_0569', '0501_mark_introduce_zulip_view_modals_as_read')
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0483' AND '0500'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0502' AND '0575'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0577' AND '0621'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0623' AND '0638'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0640' AND '0822')
    ) THEN
        RETURN;
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0480_realm_backfill_uuid_and_secret'
    ) THEN
        RAISE EXCEPTION 'Missing prerequisite zerver migration 0480_realm_backfill_uuid_and_secret';
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0481_alter_realm_uuid_alter_realm_uuid_owner_secret'
    ) THEN
        ALTER TABLE zulip.zerver_realm ALTER COLUMN uuid SET NOT NULL, ALTER COLUMN uuid_owner_secret SET NOT NULL;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0481_alter_realm_uuid_alter_realm_uuid_owner_secret', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0482_automatically_follow_unmute_topics_policy_defaults'
    ) THEN
        UPDATE zulip.zerver_realmuserdefault
        SET automatically_follow_topics_policy = 3, automatically_unmute_topics_in_muted_streams_policy = 2 WHERE id > 0;
        UPDATE zulip.zerver_userprofile
        SET automatically_follow_topics_policy = 3, automatically_unmute_topics_in_muted_streams_policy = 2 WHERE id > 0;
        SET CONSTRAINTS ALL IMMEDIATE;
        ALTER TABLE zulip.zerver_realmuserdefault
            ALTER COLUMN automatically_follow_topics_policy SET NOT NULL,
            ALTER COLUMN automatically_unmute_topics_in_muted_streams_policy SET NOT NULL;
        ALTER TABLE zulip.zerver_userprofile
            ALTER COLUMN automatically_follow_topics_policy SET NOT NULL,
            ALTER COLUMN automatically_unmute_topics_in_muted_streams_policy SET NOT NULL;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0482_automatically_follow_unmute_topics_policy_defaults', clock_timestamp());
        SET CONSTRAINTS ALL DEFERRED;
    END IF;

    ALTER TABLE zulip.zerver_realmuserdefault
        RENAME COLUMN escape_navigates_to_default_view TO web_escape_navigates_to_home_view;
    ALTER TABLE zulip.zerver_realmuserdefault RENAME COLUMN default_view TO web_home_view;
    ALTER TABLE zulip.zerver_userprofile RENAME COLUMN escape_navigates_to_default_view TO web_escape_navigates_to_home_view;
    ALTER TABLE zulip.zerver_userprofile RENAME COLUMN default_view TO web_home_view;
    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0483_rename_escape_navigates_to_default_view_realmuserdefault_web_escape_navigates_to_home_view_and_more',
        clock_timestamp());
END
$upgrade$;
