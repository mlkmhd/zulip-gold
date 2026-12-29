LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

DO $upgrade$
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name <> '0517_resort_edit_history'
        AND (name IN ('0001_squashed_0569', '0501_mark_introduce_zulip_view_modals_as_read')
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0486' AND '0500'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0502' AND '0575'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0577' AND '0621'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0623' AND '0638'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0640' AND '0822')
    ) THEN
        RETURN;
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0483_rename_escape_navigates_to_default_view_realmuserdefault_web_escape_navigates_to_home_view_and_more'
    ) THEN
        RAISE EXCEPTION 'Missing prerequisite zerver migration 0483 for home view preferences';
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0484_preregistrationrealm_default_language'
    ) THEN
        ALTER TABLE zulip.zerver_preregistrationrealm ADD COLUMN default_language varchar(50) NOT NULL DEFAULT 'en';
        ALTER TABLE zulip.zerver_preregistrationrealm ALTER COLUMN default_language DROP DEFAULT;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0484_preregistrationrealm_default_language', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0485_alter_usermessage_flags_and_add_index'
    ) THEN
        IF EXISTS (
            SELECT FROM pg_catalog.pg_index
            WHERE indexrelid = to_regclass('zulip.zerver_usermessage_any_mentioned_message_id') AND NOT indisvalid
        ) THEN
            DROP INDEX zulip.zerver_usermessage_any_mentioned_message_id;
        END IF;
        CREATE INDEX IF NOT EXISTS zerver_usermessage_any_mentioned_message_id
            ON zulip.zerver_usermessage (user_profile_id, message_id) WHERE (flags & 120::bigint) <> 0;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0485_alter_usermessage_flags_and_add_index', clock_timestamp());
    END IF;

    UPDATE zulip.zerver_usermessage SET flags = flags & ~480::bigint
    WHERE id > 0 AND (flags & 480::bigint) <> 0;
    DROP INDEX IF EXISTS zulip.zerver_usermessage_temp_clear_flags;
    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0486_clear_old_data_for_unused_usermessage_flags', clock_timestamp());
END
$upgrade$;
