LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

DO $upgrade$
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name <> '0517_resort_edit_history'
        AND (name = '0001_squashed_0569'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0508' AND '0575'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0577' AND '0621'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0623' AND '0638'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0640' AND '0822')
    ) THEN
        RETURN;
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0504_customprofilefield_required'
    ) THEN
        RAISE EXCEPTION 'Missing prerequisite zerver migration 0504_customprofilefield_required';
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0505_realmuserdefault_web_font_size_px_and_more'
    ) THEN
        ALTER TABLE zulip.zerver_realmuserdefault
            ADD COLUMN web_font_size_px smallint NOT NULL DEFAULT 14 CHECK (web_font_size_px >= 0),
            ADD COLUMN web_line_height_percent smallint NOT NULL DEFAULT 122 CHECK (web_line_height_percent >= 0);
        ALTER TABLE zulip.zerver_realmuserdefault
            ALTER COLUMN web_font_size_px DROP DEFAULT, ALTER COLUMN web_line_height_percent DROP DEFAULT;
        ALTER TABLE zulip.zerver_userprofile
            ADD COLUMN web_font_size_px smallint NOT NULL DEFAULT 14 CHECK (web_font_size_px >= 0),
            ADD COLUMN web_line_height_percent smallint NOT NULL DEFAULT 122 CHECK (web_line_height_percent >= 0);
        ALTER TABLE zulip.zerver_userprofile
            ALTER COLUMN web_font_size_px DROP DEFAULT, ALTER COLUMN web_line_height_percent DROP DEFAULT;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0505_realmuserdefault_web_font_size_px_and_more', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0506_realm_require_unique_names'
    ) THEN
        ALTER TABLE zulip.zerver_realm ADD COLUMN require_unique_names boolean NOT NULL DEFAULT false;
        ALTER TABLE zulip.zerver_realm ALTER COLUMN require_unique_names DROP DEFAULT;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0506_realm_require_unique_names', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0507_rework_realm_upload_quota_gb'
    ) THEN
        ALTER TABLE zulip.zerver_realm DROP COLUMN upload_quota_gb, ADD COLUMN custom_upload_quota_gb integer;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0507_rework_realm_upload_quota_gb', clock_timestamp());
    END IF;

    ALTER TABLE zulip.zerver_realmuserdefault ADD COLUMN receives_typing_notifications boolean NOT NULL DEFAULT true;
    ALTER TABLE zulip.zerver_userprofile ADD COLUMN receives_typing_notifications boolean NOT NULL DEFAULT true;
    ALTER TABLE zulip.zerver_realmuserdefault ALTER COLUMN receives_typing_notifications DROP DEFAULT;
    ALTER TABLE zulip.zerver_userprofile ALTER COLUMN receives_typing_notifications DROP DEFAULT;
    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0508_realmuserdefault_receives_typing_notifications_and_more', clock_timestamp());
END
$upgrade$;
