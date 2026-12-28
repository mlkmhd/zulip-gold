LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

DO $upgrade$
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND (name = '0001_squashed_0569'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0552' AND '0575'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0577' AND '0621'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0623' AND '0638'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0640' AND '0822')
    ) THEN
        RETURN;
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0546_rename_huddle_directmessagegroup_and_more'
    ) THEN
        RAISE EXCEPTION 'Missing prerequisite zerver migration 0546_rename_huddle_directmessagegroup_and_more';
    END IF;

    IF NOT EXISTS (SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0547_realmuserdefault_web_navigate_to_sent_message_and_more') THEN
        ALTER TABLE zulip.zerver_realmuserdefault ADD COLUMN web_navigate_to_sent_message boolean DEFAULT true NOT NULL;
        ALTER TABLE zulip.zerver_realmuserdefault ALTER COLUMN web_navigate_to_sent_message DROP DEFAULT;
        ALTER TABLE zulip.zerver_userprofile ADD COLUMN web_navigate_to_sent_message boolean DEFAULT true NOT NULL;
        ALTER TABLE zulip.zerver_userprofile ALTER COLUMN web_navigate_to_sent_message DROP DEFAULT;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0547_realmuserdefault_web_navigate_to_sent_message_and_more', clock_timestamp());
    END IF;

    IF NOT EXISTS (SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0548_realmuserdefault_web_channel_default_view_and_more') THEN
        ALTER TABLE zulip.zerver_realmuserdefault ADD COLUMN web_channel_default_view smallint DEFAULT 1 NOT NULL;
        ALTER TABLE zulip.zerver_userprofile ADD COLUMN web_channel_default_view smallint DEFAULT 1 NOT NULL;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0548_realmuserdefault_web_channel_default_view_and_more', clock_timestamp());
    END IF;

    IF NOT EXISTS (SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0549_realm_direct_message_initiator_group_and_more') THEN
        ALTER TABLE zulip.zerver_realm
            ADD COLUMN direct_message_initiator_group_id bigint,
            ADD COLUMN direct_message_permission_group_id bigint,
            ADD CONSTRAINT zerver_realm_direct_message_initi_e7f0ea74_fk_zerver_us
                FOREIGN KEY (direct_message_initiator_group_id) REFERENCES zulip.zerver_usergroup(id)
                DEFERRABLE INITIALLY DEFERRED,
            ADD CONSTRAINT zerver_realm_direct_message_permi_df6cc218_fk_zerver_us
                FOREIGN KEY (direct_message_permission_group_id) REFERENCES zulip.zerver_usergroup(id)
                DEFERRABLE INITIALLY DEFERRED;
        CREATE INDEX zerver_realm_direct_message_initiator_group_id_e7f0ea74
            ON zulip.zerver_realm (direct_message_initiator_group_id);
        CREATE INDEX zerver_realm_direct_message_permission_group_id_df6cc218
            ON zulip.zerver_realm (direct_message_permission_group_id);
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0549_realm_direct_message_initiator_group_and_more', clock_timestamp());
    END IF;

    IF NOT EXISTS (SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0550_set_default_value_for_realm_direct_message_initiator_group_and_more') THEN
        UPDATE zulip.zerver_realm AS realm SET direct_message_initiator_group_id = system.usergroup_ptr_id
        FROM zulip.zerver_namedusergroup AS system
        WHERE system.realm_id = realm.id AND system.is_system_group AND system.name = 'role:everyone'
            AND realm.direct_message_initiator_group_id IS NULL;
        UPDATE zulip.zerver_realm AS realm SET direct_message_permission_group_id = system.usergroup_ptr_id
        FROM zulip.zerver_namedusergroup AS system
        WHERE system.realm_id = realm.id AND system.is_system_group
            AND system.name = CASE WHEN realm.private_message_policy = 2 THEN 'role:nobody' ELSE 'role:everyone' END
            AND realm.direct_message_permission_group_id IS NULL;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0550_set_default_value_for_realm_direct_message_initiator_group_and_more', clock_timestamp());
    END IF;

    IF NOT EXISTS (SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0551_alter_realm_direct_message_initiator_group_and_more') THEN
        -- Apply pending FK trigger events before altering the updated table.
        SET CONSTRAINTS ALL IMMEDIATE;
        ALTER TABLE zulip.zerver_realm
            ALTER COLUMN direct_message_initiator_group_id SET NOT NULL,
            ALTER COLUMN direct_message_permission_group_id SET NOT NULL;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0551_alter_realm_direct_message_initiator_group_and_more', clock_timestamp());
    END IF;

    ALTER TABLE zulip.zerver_realm DROP COLUMN private_message_policy;
    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0552_remove_realm_private_message_policy', clock_timestamp());
END
$upgrade$;
