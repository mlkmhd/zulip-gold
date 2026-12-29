LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

DO $upgrade$
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name <> '0517_resort_edit_history'
        AND (name IN ('0001_squashed_0569', '0501_mark_introduce_zulip_view_modals_as_read')
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0468' AND '0500'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0502' AND '0575'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0577' AND '0621'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0623' AND '0638'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0640' AND '0822')
    ) THEN
        RETURN;
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0464_remove_realmplayground_url_prefix'
    ) THEN
        RAISE EXCEPTION 'Missing prerequisite zerver migration 0464_remove_realmplayground_url_prefix';
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0465_backfill_scheduledmessagenotificationemail_trigger'
    ) THEN
        UPDATE zulip.zerver_scheduledmessagenotificationemail SET trigger = 'direct_message'
        WHERE trigger = 'private_message';
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0465_backfill_scheduledmessagenotificationemail_trigger', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0466_realmfilter_order'
    ) THEN
        ALTER TABLE zulip.zerver_realmfilter ADD COLUMN "order" integer NOT NULL DEFAULT 0;
        ALTER TABLE zulip.zerver_realmfilter ALTER COLUMN "order" DROP DEFAULT;
        UPDATE zulip.zerver_realmfilter SET "order" = id;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0466_realmfilter_order', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0467_rename_extradata_realmauditlog_extra_data_json'
    ) THEN
        ALTER TABLE zulip.zerver_realmauditlog DROP COLUMN extra_data;
        ALTER TABLE zulip.zerver_realmauditlog RENAME COLUMN extra_data_json TO extra_data;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0467_rename_extradata_realmauditlog_extra_data_json', clock_timestamp());
    END IF;

    UPDATE zulip.zerver_scheduledemail AS email
    SET data = jsonb_set(email.data::jsonb, '{template_prefix}', to_jsonb(templates.current_name))::text
    FROM (VALUES
        ('zerver/emails/followup_day1', 'zerver/emails/account_registered'),
        ('zerver/emails/followup_day2', 'zerver/emails/onboarding_zulip_topics')
    ) AS templates(old_name, current_name)
    WHERE CASE WHEN email.type = 1 THEN email.data::jsonb ->> 'template_prefix' END = templates.old_name;
    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0468_rename_followup_day_email_templates', clock_timestamp());
END
$upgrade$;
