LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

DO $upgrade$
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name <> '0517_resort_edit_history'
        AND (name = '0001_squashed_0569'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0511' AND '0575'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0577' AND '0621'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0623' AND '0638'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0640' AND '0822')
    ) THEN
        RETURN;
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0509_fix_emoji_metadata'
    ) THEN
        RAISE EXCEPTION 'Missing prerequisite zerver migration 0509_fix_emoji_metadata';
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0510_add_realmauditlog_realm_event_type_index'
    ) THEN
        IF EXISTS (
            SELECT FROM pg_catalog.pg_index
            WHERE indexrelid = to_regclass('zulip.zerver_realmauditlog_realm__event_type__event_time')
            AND NOT indisvalid
        ) THEN
            DROP INDEX zulip.zerver_realmauditlog_realm__event_type__event_time;
        END IF;
        CREATE INDEX IF NOT EXISTS zerver_realmauditlog_realm__event_type__event_time
            ON zulip.zerver_realmauditlog (realm_id, event_type, event_time);
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0510_add_realmauditlog_realm_event_type_index', clock_timestamp());
    END IF;

    IF EXISTS (
        SELECT FROM zulip.zerver_realmauditlog
        WHERE event_type = 601 AND acting_user_id IS NOT NULL AND modified_stream_id IS NULL
    ) THEN
        RAISE EXCEPTION 'Channel creation audit has an actor but no channel during zerver migration 0511';
    END IF;

    ALTER TABLE zulip.zerver_stream ADD COLUMN IF NOT EXISTS creator_id integer;
    IF NOT EXISTS (
        SELECT FROM pg_catalog.pg_constraint WHERE conrelid = 'zulip.zerver_stream'::regclass
        AND conname = 'zerver_stream_creator_id_65aeba7e_fk_zerver_userprofile_id'
    ) THEN
        ALTER TABLE zulip.zerver_stream
            ADD CONSTRAINT zerver_stream_creator_id_65aeba7e_fk_zerver_userprofile_id
            FOREIGN KEY (creator_id) REFERENCES zulip.zerver_userprofile(id) DEFERRABLE INITIALLY DEFERRED;
    END IF;
    CREATE INDEX IF NOT EXISTS zerver_stream_creator_id_65aeba7e ON zulip.zerver_stream (creator_id);

    WITH creation AS (
        SELECT DISTINCT ON (modified_stream_id) modified_stream_id, acting_user_id
        FROM zulip.zerver_realmauditlog
        WHERE event_type = 601 AND acting_user_id IS NOT NULL
        ORDER BY modified_stream_id, event_time, id
    )
    UPDATE zulip.zerver_stream AS channel SET creator_id = creation.acting_user_id
    FROM creation WHERE channel.id = creation.modified_stream_id;
    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0511_stream_creator', clock_timestamp());

    SET CONSTRAINTS ALL IMMEDIATE;
    SET CONSTRAINTS ALL DEFERRED;
END
$upgrade$;
