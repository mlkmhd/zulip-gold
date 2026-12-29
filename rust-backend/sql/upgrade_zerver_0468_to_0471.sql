LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

DO $upgrade$
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name <> '0517_resort_edit_history'
        AND (name IN ('0001_squashed_0569', '0501_mark_introduce_zulip_view_modals_as_read')
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0471' AND '0500'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0502' AND '0575'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0577' AND '0621'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0623' AND '0638'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0640' AND '0822')
    ) THEN
        RETURN;
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0468_rename_followup_day_email_templates'
    ) THEN
        RAISE EXCEPTION 'Missing prerequisite zerver migration 0468_rename_followup_day_email_templates';
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0469_realm_create_multiuse_invite_group'
    ) THEN
        ALTER TABLE zulip.zerver_realm ADD COLUMN create_multiuse_invite_group_id integer
            CONSTRAINT zerver_realm_create_multiuse_invi_28a8b9cb_fk_zerver_us
            REFERENCES zulip.zerver_usergroup(id) DEFERRABLE INITIALLY DEFERRED;
        CREATE INDEX zerver_realm_create_multiuse_invite_group_id_28a8b9cb
            ON zulip.zerver_realm (create_multiuse_invite_group_id);
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0469_realm_create_multiuse_invite_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0470_set_default_value_for_create_multiuse_invite_group'
    ) THEN
        UPDATE zulip.zerver_realm AS realm
        SET create_multiuse_invite_group_id = (
            SELECT groups.id FROM zulip.zerver_usergroup AS groups
            WHERE groups.realm_id = realm.id AND groups.is_system_group AND groups.name = 'role:administrators'
        )
        WHERE realm.create_multiuse_invite_group_id IS NULL;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0470_set_default_value_for_create_multiuse_invite_group', clock_timestamp());
        SET CONSTRAINTS ALL IMMEDIATE;
        SET CONSTRAINTS ALL DEFERRED;
    END IF;

    ALTER TABLE zulip.zerver_realm ALTER COLUMN create_multiuse_invite_group_id SET NOT NULL;
    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0471_alter_realm_create_multiuse_invite_group', clock_timestamp());
END
$upgrade$;
