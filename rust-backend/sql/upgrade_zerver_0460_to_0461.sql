LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

DO $upgrade$
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name <> '0517_resort_edit_history'
        AND (name IN ('0001_squashed_0569', '0501_mark_introduce_zulip_view_modals_as_read')
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0461' AND '0500'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0502' AND '0575'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0577' AND '0621'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0623' AND '0638'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0640' AND '0822')
    ) THEN
        RETURN;
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0460_backfill_realmauditlog_extradata_to_json_field'
    ) THEN
        RAISE EXCEPTION 'Missing prerequisite zerver migration 0460_backfill_realmauditlog_extradata_to_json_field';
    END IF;

    UPDATE zulip.zerver_realm SET default_code_block_language = ''
    WHERE default_code_block_language IS NULL;
    ALTER TABLE zulip.zerver_realm ALTER COLUMN default_code_block_language SET NOT NULL;
    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0461_alter_realm_default_code_block_language', clock_timestamp());
END
$upgrade$;
