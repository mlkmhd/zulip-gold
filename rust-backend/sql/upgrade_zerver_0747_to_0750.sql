LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

DO $upgrade$
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND substring(name FROM '^[0-9]{4}') BETWEEN '0750' AND '0822'
    ) THEN
        RETURN;
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0747_realmcreationstatus'
    ) THEN
        RAISE EXCEPTION 'Missing prerequisite zerver migration 0747_realmcreationstatus';
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'confirmation'
        AND name = '0017_delete_realmcreationkey'
    ) THEN
        RAISE EXCEPTION 'Missing prerequisite confirmation migration 0017_delete_realmcreationkey';
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0748_channelfolder_add_order'
    ) THEN
        ALTER TABLE zulip.zerver_channelfolder ADD COLUMN "order" integer DEFAULT 0 NOT NULL;
        ALTER TABLE zulip.zerver_channelfolder ALTER COLUMN "order" DROP DEFAULT;
        WITH ranked AS (
            SELECT id, row_number() OVER (PARTITION BY realm_id ORDER BY lower(name), id) - 1 AS position
            FROM zulip.zerver_channelfolder
        )
        UPDATE zulip.zerver_channelfolder AS folder SET "order" = ranked.position
        FROM ranked WHERE ranked.id = folder.id;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0748_channelfolder_add_order', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0749_scheduledmessage_reminder_note_text'
    ) THEN
        ALTER TABLE zulip.zerver_scheduledmessage ADD COLUMN reminder_note text;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0749_scheduledmessage_reminder_note_text', clock_timestamp());
    END IF;

    ALTER TABLE zulip.zerver_realm ADD COLUMN welcome_message_custom_text text DEFAULT '' NOT NULL;
    ALTER TABLE zulip.zerver_realm ALTER COLUMN welcome_message_custom_text DROP DEFAULT;
    ALTER TABLE zulip.zerver_multiuseinvite ADD COLUMN welcome_message_custom_text text;
    ALTER TABLE zulip.zerver_preregistrationuser ADD COLUMN welcome_message_custom_text text;
    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0750_multiuseinvite_welcome_message_custom_text_and_more', clock_timestamp());
END
$upgrade$;
