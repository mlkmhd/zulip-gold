LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

DO $upgrade$
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name <> '0517_resort_edit_history'
        AND (name IN ('0001_squashed_0569', '0501_mark_introduce_zulip_view_modals_as_read')
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0490' AND '0500'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0502' AND '0575'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0577' AND '0621'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0623' AND '0638'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0640' AND '0822')
    ) THEN
        RETURN;
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0486_clear_old_data_for_unused_usermessage_flags'
    ) THEN
        RAISE EXCEPTION 'Missing prerequisite zerver migration 0486 for user message flags';
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0487_realm_can_access_all_users_group'
    ) THEN
        ALTER TABLE zulip.zerver_realm ADD COLUMN can_access_all_users_group_id integer,
            ADD CONSTRAINT zerver_realm_can_access_all_users_692c7cc6_fk_zerver_us
                FOREIGN KEY (can_access_all_users_group_id) REFERENCES zulip.zerver_usergroup(id)
                DEFERRABLE INITIALLY DEFERRED;
        CREATE INDEX zerver_realm_can_access_all_users_group_id_692c7cc6
            ON zulip.zerver_realm (can_access_all_users_group_id);
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0487_realm_can_access_all_users_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0488_set_default_value_for_can_access_all_users_group'
    ) THEN
        UPDATE zulip.zerver_realm AS realm SET can_access_all_users_group_id = (
            SELECT all_members.id FROM zulip.zerver_usergroup AS all_members
            WHERE all_members.realm_id = realm.id AND all_members.is_system_group AND all_members.name = 'role:everyone'
        ) WHERE realm.can_access_all_users_group_id IS NULL;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0488_set_default_value_for_can_access_all_users_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0489_alter_realm_can_access_all_users_group'
    ) THEN
        SET CONSTRAINTS ALL IMMEDIATE;
        ALTER TABLE zulip.zerver_realm ALTER COLUMN can_access_all_users_group_id SET NOT NULL;
        SET CONSTRAINTS ALL DEFERRED;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0489_alter_realm_can_access_all_users_group', clock_timestamp());
    END IF;

    UPDATE zulip.zerver_userprofile SET desktop_icon_count_display = desktop_icon_count_display + 1
    WHERE desktop_icon_count_display IN (2, 3);
    UPDATE zulip.zerver_realmuserdefault SET desktop_icon_count_display = desktop_icon_count_display + 1
    WHERE desktop_icon_count_display IN (2, 3);
    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0490_renumber_options_desktop_icon_count_display', clock_timestamp());
    SET CONSTRAINTS ALL IMMEDIATE;
    SET CONSTRAINTS ALL DEFERRED;
END
$upgrade$;
