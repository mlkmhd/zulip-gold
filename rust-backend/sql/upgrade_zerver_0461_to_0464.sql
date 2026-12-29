LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

DO $upgrade$
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name <> '0517_resort_edit_history'
        AND (name IN ('0001_squashed_0569', '0501_mark_introduce_zulip_view_modals_as_read')
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0464' AND '0500'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0502' AND '0575'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0577' AND '0621'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0623' AND '0638'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0640' AND '0822')
    ) THEN
        RETURN;
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0461_alter_realm_default_code_block_language'
    ) THEN
        RAISE EXCEPTION 'Missing prerequisite zerver migration 0461_alter_realm_default_code_block_language';
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0462_realmplayground_url_template'
    ) THEN
        ALTER TABLE zulip.zerver_realmplayground ADD COLUMN url_template text;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0462_realmplayground_url_template', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0463_backfill_realmplayground_url_template'
    ) THEN
        -- Only the final code placeholder should expand in a legacy URL prefix.
        UPDATE zulip.zerver_realmplayground
        SET url_template = replace(replace(url_prefix, '{', '%7B'), '}', '%7D') || '{code}'
        WHERE url_template IS NULL;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0463_backfill_realmplayground_url_template', clock_timestamp());
    END IF;

    ALTER TABLE zulip.zerver_realmplayground DROP COLUMN url_prefix, ALTER COLUMN url_template SET NOT NULL;
    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0464_remove_realmplayground_url_prefix', clock_timestamp());
END
$upgrade$;
