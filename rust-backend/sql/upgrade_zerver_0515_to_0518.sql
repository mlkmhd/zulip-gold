LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

DO $upgrade$
DECLARE
    registration_type integer;
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND (name = '0001_squashed_0569'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0518' AND '0575'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0577' AND '0621'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0623' AND '0638'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0640' AND '0822')
    ) THEN
        RETURN;
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0515_rename_named_group_can_mention_group_namedusergroup_can_mention_group_and_more'
    ) THEN
        RAISE EXCEPTION 'Missing prerequisite zerver migration 0515 for named user groups';
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0516_fix_confirmation_preregistrationusers'
    ) THEN
        SELECT id INTO STRICT registration_type FROM zulip.django_content_type
        WHERE app_label = 'zerver' AND model = 'preregistrationuser';

        WITH ranked AS (
            SELECT confirmation.id, row_number() OVER (
                PARTITION BY confirmation.object_id ORDER BY confirmation.id
            ) AS position
            FROM zulip.confirmation_confirmation AS confirmation
            JOIN zulip.zerver_preregistrationuser AS preregistration ON preregistration.id = confirmation.object_id
            WHERE confirmation.content_type_id = registration_type AND preregistration.referred_by_id IS NOT NULL
        )
        DELETE FROM zulip.confirmation_confirmation AS confirmation USING ranked
        WHERE confirmation.id = ranked.id AND ranked.position > 1;

        CREATE TEMPORARY TABLE zerver_0516_no_confirmations ON COMMIT DROP AS
        SELECT id FROM zulip.zerver_preregistrationuser AS preregistration
        WHERE referred_by_id IS NOT NULL AND NOT EXISTS (
            SELECT FROM zulip.confirmation_confirmation AS confirmation
            WHERE confirmation.object_id = preregistration.id AND confirmation.content_type_id = registration_type
        );
        DELETE FROM zulip.zerver_preregistrationuser_streams AS subscription USING zerver_0516_no_confirmations AS orphan
        WHERE subscription.preregistrationuser_id = orphan.id;
        DELETE FROM zulip.zerver_preregistrationuser AS preregistration USING zerver_0516_no_confirmations AS orphan
        WHERE preregistration.id = orphan.id;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0516_fix_confirmation_preregistrationusers', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0517_resort_edit_history'
    ) THEN
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0517_resort_edit_history', clock_timestamp());
    END IF;

    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0518_merge', clock_timestamp());

    SET CONSTRAINTS ALL IMMEDIATE;
    SET CONSTRAINTS ALL DEFERRED;
END
$upgrade$;
