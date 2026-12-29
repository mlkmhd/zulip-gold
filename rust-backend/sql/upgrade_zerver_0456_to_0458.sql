LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

DO $upgrade$
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name <> '0517_resort_edit_history'
        AND (name IN ('0001_squashed_0569', '0501_mark_introduce_zulip_view_modals_as_read')
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0458' AND '0500'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0502' AND '0575'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0577' AND '0621'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0623' AND '0638'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0640' AND '0822')
    ) THEN
        RETURN;
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0457_backfill_scheduledmessagenotificationemail_trigger'
    ) THEN
        IF NOT EXISTS (
            SELECT FROM zulip.django_migrations WHERE app = 'zerver'
            AND name = '0456_alter_usergroup_can_mention_group'
        ) THEN
            RAISE EXCEPTION 'Missing prerequisite zerver migration 0456_alter_usergroup_can_mention_group';
        END IF;
        UPDATE zulip.zerver_scheduledmessagenotificationemail
        SET trigger = CASE trigger WHEN 'wildcard_mentioned' THEN 'stream_wildcard_mentioned'
            ELSE 'stream_wildcard_mentioned_in_followed_topic' END
        WHERE trigger IN ('wildcard_mentioned', 'followed_topic_wildcard_mentioned');
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0457_backfill_scheduledmessagenotificationemail_trigger', clock_timestamp());
    END IF;

    ALTER TABLE zulip.zerver_realmauditlog ADD COLUMN modified_user_group_id integer
        CONSTRAINT zerver_realmauditlog_modified_user_group__56329312_fk_zerver_us
        REFERENCES zulip.zerver_usergroup(id) DEFERRABLE INITIALLY DEFERRED;
    CREATE INDEX zerver_realmauditlog_modified_user_group_id_56329312
        ON zulip.zerver_realmauditlog (modified_user_group_id);
    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0458_realmauditlog_modified_user_group', clock_timestamp());
END
$upgrade$;
