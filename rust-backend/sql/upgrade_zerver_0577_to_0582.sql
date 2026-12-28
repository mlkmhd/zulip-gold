LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

DO $upgrade$
DECLARE
    legacy_groups CONSTANT text[] :=
        ARRAY['role:members', 'role:administrators', 'role:fullmembers', 'role:moderators', 'role:everyone'];
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND (substring(name FROM '^[0-9]{4}') BETWEEN '0582' AND '0621'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0623' AND '0638'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0640' AND '0822')
    ) THEN
        RETURN;
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0577_merge_20240829_0153'
    ) THEN
        RAISE EXCEPTION 'Missing prerequisite zerver migration 0577_merge_20240829_0153';
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0578_namedusergroup_deactivated'
    ) THEN
        ALTER TABLE zulip.zerver_namedusergroup ADD COLUMN deactivated boolean NOT NULL DEFAULT false;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0578_namedusergroup_deactivated', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0579_realm_can_delete_own_message_group'
    ) THEN
        ALTER TABLE zulip.zerver_realm ADD COLUMN can_delete_own_message_group_id bigint,
            ADD CONSTRAINT zerver_realm_can_delete_own_messa_f5a22b08_fk_zerver_us
                FOREIGN KEY (can_delete_own_message_group_id)
                REFERENCES zulip.zerver_usergroup (id) DEFERRABLE INITIALLY DEFERRED;
        CREATE INDEX zerver_realm_can_delete_own_message_group_id_f5a22b08
            ON zulip.zerver_realm (can_delete_own_message_group_id);
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0579_realm_can_delete_own_message_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
            AND name = '0580_set_default_value_for_can_delete_own_message_group'
    ) THEN
        UPDATE zulip.zerver_realm AS realm SET can_delete_own_message_group_id = named.usergroup_ptr_id
        FROM zulip.zerver_namedusergroup AS named
        WHERE realm.can_delete_own_message_group_id IS NULL AND named.realm_id = realm.id AND named.is_system_group
            AND named.name = legacy_groups[realm.delete_own_message_policy];
        SET CONSTRAINTS ALL IMMEDIATE;
        SET CONSTRAINTS ALL DEFERRED;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0580_set_default_value_for_can_delete_own_message_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
            AND name = '0581_alter_realm_can_delete_own_message_group'
    ) THEN
        ALTER TABLE zulip.zerver_realm ALTER COLUMN can_delete_own_message_group_id SET NOT NULL;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0581_alter_realm_can_delete_own_message_group', clock_timestamp());
    END IF;

    ALTER TABLE zulip.zerver_realm DROP COLUMN delete_own_message_policy;
    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0582_remove_realm_delete_own_message_policy', clock_timestamp());
END
$upgrade$;
