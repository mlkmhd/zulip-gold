LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

DO $upgrade$
DECLARE
    renamed record;
    old_constraint text;
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name <> '0517_resort_edit_history'
        AND (name IN ('0001_squashed_0569', '0500_realm_zulip_update_announcements_stream',
                      '0501_mark_introduce_zulip_view_modals_as_read')
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0502' AND '0575'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0577' AND '0621'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0623' AND '0638'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0640' AND '0822')
    ) THEN
        RETURN;
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0497_resort_edit_history'
    ) THEN
        RAISE EXCEPTION 'Missing prerequisite zerver migration 0497_resort_edit_history';
    END IF;

    FOR renamed IN SELECT * FROM (VALUES
        ('0498_rename_notifications_stream_realm_new_stream_announcements_stream',
         'notifications_stream_id', 'new_stream_announcements_stream_id',
         'zerver_realm_notifications_stream_id_f07609e9', 'zerver_realm_new_stream_announcements_stream_id_dc0a0303',
         'zerver_realm_new_stream_announcem_dc0a0303_fk_zerver_st'),
        ('0499_rename_signup_notifications_stream_realm_signup_announcements_stream',
         'signup_notifications_stream_id', 'signup_announcements_stream_id',
         'zerver_realm_signup_notifications_stream_id_1e735af4', 'zerver_realm_signup_announcements_stream_id_9bdc4b8b',
         'zerver_realm_signup_announcements_9bdc4b8b_fk_zerver_st')
    ) AS field_changes(migration, old_column, new_column, old_index, new_index, new_constraint)
    LOOP
        IF NOT EXISTS (
            SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = renamed.migration
        ) THEN
            SELECT fk.conname INTO STRICT old_constraint FROM pg_catalog.pg_constraint AS fk
            JOIN pg_catalog.pg_attribute AS attr ON attr.attrelid = fk.conrelid AND fk.conkey = ARRAY[attr.attnum]
            WHERE fk.contype = 'f' AND fk.conrelid = 'zulip.zerver_realm'::regclass
                AND fk.confrelid = 'zulip.zerver_stream'::regclass AND attr.attname = renamed.old_column;
            EXECUTE format('ALTER TABLE zulip.zerver_realm RENAME COLUMN %I TO %I', renamed.old_column, renamed.new_column);
            EXECUTE format('ALTER TABLE zulip.zerver_realm RENAME CONSTRAINT %I TO %I', old_constraint, renamed.new_constraint);
            EXECUTE format('ALTER INDEX IF EXISTS zulip.%I RENAME TO %I', renamed.old_index, renamed.new_index);
            EXECUTE format('CREATE INDEX IF NOT EXISTS %I ON zulip.zerver_realm (%I)', renamed.new_index, renamed.new_column);
            INSERT INTO zulip.django_migrations (app, name, applied)
            VALUES ('zerver', renamed.migration, clock_timestamp());
        END IF;
    END LOOP;

    ALTER TABLE zulip.zerver_realm ADD COLUMN zulip_update_announcements_stream_id integer,
        ADD CONSTRAINT zerver_realm_zulip_update_announc_b7809c68_fk_zerver_st
        FOREIGN KEY (zulip_update_announcements_stream_id) REFERENCES zulip.zerver_stream(id) DEFERRABLE INITIALLY DEFERRED;
    CREATE INDEX zerver_realm_zulip_update_announcements_stream_id_b7809c68
        ON zulip.zerver_realm (zulip_update_announcements_stream_id);

    UPDATE zulip.zerver_realm SET zulip_update_announcements_stream_id = new_stream_announcements_stream_id
    WHERE new_stream_announcements_stream_id IS NOT NULL;
    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0500_realm_zulip_update_announcements_stream', clock_timestamp());
    SET CONSTRAINTS ALL IMMEDIATE;
    SET CONSTRAINTS ALL DEFERRED;
END
$upgrade$;
