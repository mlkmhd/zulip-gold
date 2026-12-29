LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

DO $upgrade$
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name <> '0517_resort_edit_history'
        AND (name = '0001_squashed_0569'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0504' AND '0575'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0577' AND '0621'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0623' AND '0638'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0640' AND '0822')
    ) THEN
        RETURN;
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0502_merge_20240319_2236'
    ) THEN
        RAISE EXCEPTION 'Missing prerequisite zerver migration 0502_merge_20240319_2236';
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0503_realm_zulip_update_announcements_level'
    ) THEN
        ALTER TABLE zulip.zerver_realm ADD COLUMN zulip_update_announcements_level integer
            CHECK (zulip_update_announcements_level >= 0);
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0503_realm_zulip_update_announcements_level', clock_timestamp());
    END IF;

    ALTER TABLE zulip.zerver_customprofilefield ADD COLUMN required boolean NOT NULL DEFAULT false;
    ALTER TABLE zulip.zerver_customprofilefield ALTER COLUMN required DROP DEFAULT;
    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0504_customprofilefield_required', clock_timestamp());
END
$upgrade$;
