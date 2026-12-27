LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

DO $upgrade$
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND substring(name FROM '^[0-9]{4}') BETWEEN '0762' AND '0822'
    ) THEN
        RETURN;
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0757_realmuserdefault_web_inbox_show_channel_folders_and_more'
    ) THEN
        IF NOT EXISTS (
            SELECT FROM zulip.django_migrations WHERE app = 'zerver'
            AND name = '0756_handle_same_anonymous_group_used_for_multiple_streams'
        ) THEN
            RAISE EXCEPTION 'Missing prerequisite zerver migration 0756_handle_same_anonymous_group_used_for_multiple_streams';
        END IF;
        ALTER TABLE zulip.zerver_realmuserdefault ADD COLUMN web_inbox_show_channel_folders boolean DEFAULT true NOT NULL;
        ALTER TABLE zulip.zerver_userprofile ADD COLUMN web_inbox_show_channel_folders boolean DEFAULT true NOT NULL;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0757_realmuserdefault_web_inbox_show_channel_folders_and_more', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0758_remove_pushdevice_push_public_key_and_more'
    ) THEN
        ALTER TABLE zulip.zerver_pushdevice DROP COLUMN push_public_key;
        -- Upstream requires an empty table because the new key format has no default.
        IF EXISTS (SELECT FROM zulip.zerver_pushdevice) THEN
            RAISE EXCEPTION 'Migration 0758 requires an empty zerver_pushdevice table';
        END IF;
        ALTER TABLE zulip.zerver_pushdevice ADD COLUMN push_key bytea NOT NULL;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0758_remove_pushdevice_push_public_key_and_more', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0759_userprofile_is_imported_stub'
    ) THEN
        ALTER TABLE zulip.zerver_userprofile ADD COLUMN is_imported_stub boolean DEFAULT false NOT NULL;
        ALTER TABLE zulip.zerver_userprofile ALTER COLUMN is_imported_stub DROP DEFAULT;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0759_userprofile_is_imported_stub', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0760_preregistrationuser_is_realm_importer'
    ) THEN
        ALTER TABLE zulip.zerver_preregistrationuser ADD COLUMN is_realm_importer boolean DEFAULT false NOT NULL;
        ALTER TABLE zulip.zerver_preregistrationuser ALTER COLUMN is_realm_importer DROP DEFAULT;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0760_preregistrationuser_is_realm_importer', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0761_realm_send_channel_events_messages'
    ) THEN
        ALTER TABLE zulip.zerver_realm ADD COLUMN send_channel_events_messages boolean DEFAULT false NOT NULL;
        ALTER TABLE zulip.zerver_realm ALTER COLUMN send_channel_events_messages DROP DEFAULT;
        UPDATE zulip.zerver_realm SET send_channel_events_messages = true;
        SET CONSTRAINTS ALL IMMEDIATE;
        SET CONSTRAINTS ALL DEFERRED;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0761_realm_send_channel_events_messages', clock_timestamp());
    END IF;

    ALTER TABLE zulip.zerver_realm ADD COLUMN owner_full_content_access boolean DEFAULT false NOT NULL;
    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0762_realm_owner_full_content_access', clock_timestamp());
END
$upgrade$;
