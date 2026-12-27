LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

DO $upgrade$
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND substring(name FROM '^[0-9]{4}') BETWEEN '0739' AND '0822'
    ) THEN
        RETURN;
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0733_alter_stream_can_delete_any_message_group'
    ) THEN
        RAISE EXCEPTION 'Missing prerequisite zerver migration 0733_alter_stream_can_delete_any_message_group';
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0734_stream_can_delete_own_message_group'
    ) THEN
        ALTER TABLE zulip.zerver_stream ADD COLUMN can_delete_own_message_group_id bigint;
        ALTER TABLE zulip.zerver_stream ADD CONSTRAINT zerver_stream_can_delete_own_messa_5f3cb17a_fk_zerver_us
            FOREIGN KEY (can_delete_own_message_group_id)
            REFERENCES zulip.zerver_usergroup(id) DEFERRABLE INITIALLY DEFERRED;
        CREATE INDEX zerver_stream_can_delete_own_message_group_id_5f3cb17a
            ON zulip.zerver_stream (can_delete_own_message_group_id);
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0734_stream_can_delete_own_message_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0735_set_default_value_for_can_delete_own_message_group'
    ) THEN
        UPDATE zulip.zerver_stream AS stream SET can_delete_own_message_group_id = (
            SELECT named.usergroup_ptr_id FROM zulip.zerver_namedusergroup AS named
            WHERE named.name = 'role:nobody' AND named.is_system_group
                AND named.realm_id = stream.realm_id
        )
        WHERE stream.can_delete_own_message_group_id IS NULL;
        SET CONSTRAINTS ALL IMMEDIATE;
        SET CONSTRAINTS ALL DEFERRED;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0735_set_default_value_for_can_delete_own_message_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0736_alter_stream_can_delete_own_message_group'
    ) THEN
        ALTER TABLE zulip.zerver_stream ALTER COLUMN can_delete_own_message_group_id SET NOT NULL;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0736_alter_stream_can_delete_own_message_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0737_realm_can_set_delete_message_policy_group'
    ) THEN
        ALTER TABLE zulip.zerver_realm ADD COLUMN can_set_delete_message_policy_group_id bigint;
        ALTER TABLE zulip.zerver_realm ADD CONSTRAINT zerver_realm_can_set_delete_messa_a47ab1f1_fk_zerver_us
            FOREIGN KEY (can_set_delete_message_policy_group_id)
            REFERENCES zulip.zerver_usergroup(id) DEFERRABLE INITIALLY DEFERRED;
        CREATE INDEX zerver_realm_can_set_delete_message_policy_group_id_a47ab1f1
            ON zulip.zerver_realm (can_set_delete_message_policy_group_id);
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0737_realm_can_set_delete_message_policy_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0738_set_default_value_for_can_set_delete_message_policy_group'
    ) THEN
        UPDATE zulip.zerver_realm AS realm SET can_set_delete_message_policy_group_id = (
            SELECT named.usergroup_ptr_id FROM zulip.zerver_namedusergroup AS named
            JOIN zulip.zerver_usergroup AS base ON base.id = named.usergroup_ptr_id
            WHERE named.name = 'role:moderators' AND named.is_system_group AND base.realm_id = realm.id
        )
        WHERE realm.can_set_delete_message_policy_group_id IS NULL;
        SET CONSTRAINTS ALL IMMEDIATE;
        SET CONSTRAINTS ALL DEFERRED;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0738_set_default_value_for_can_set_delete_message_policy_group', clock_timestamp());
    END IF;

    ALTER TABLE zulip.zerver_realm ALTER COLUMN can_set_delete_message_policy_group_id SET NOT NULL;
    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0739_alter_realm_can_set_delete_message_policy_group', clock_timestamp());
END
$upgrade$;
