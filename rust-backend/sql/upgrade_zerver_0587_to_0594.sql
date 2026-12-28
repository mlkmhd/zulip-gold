LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

DO $upgrade$
DECLARE
    legacy_groups CONSTANT text[] := ARRAY['role:members', 'role:administrators', 'role:fullmembers', 'role:moderators'];
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND (substring(name FROM '^[0-9]{4}') BETWEEN '0594' AND '0621'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0623' AND '0638'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0640' AND '0822')
    ) THEN
        RETURN;
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0587_savedsnippet'
    ) THEN
        RAISE EXCEPTION 'Missing prerequisite zerver migration 0587_savedsnippet';
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0588_realm_add_can_create_groups'
    ) THEN
        ALTER TABLE zulip.zerver_realm ADD COLUMN can_create_groups_id bigint,
            ADD CONSTRAINT zerver_realm_can_create_groups_id_03f8febb_fk_zerver_us
                FOREIGN KEY (can_create_groups_id) REFERENCES zulip.zerver_usergroup (id) DEFERRABLE INITIALLY DEFERRED;
        CREATE INDEX zerver_realm_can_create_groups_id_03f8febb ON zulip.zerver_realm (can_create_groups_id);
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0588_realm_add_can_create_groups', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0589_set_can_create_groups'
    ) THEN
        UPDATE zulip.zerver_realm AS realm SET can_create_groups_id = named.usergroup_ptr_id
        FROM zulip.zerver_namedusergroup AS named
        WHERE realm.can_create_groups_id IS NULL AND named.realm_id = realm.id AND named.is_system_group
            AND named.name = legacy_groups[realm.user_group_edit_policy];
        SET CONSTRAINTS ALL IMMEDIATE;
        SET CONSTRAINTS ALL DEFERRED;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0589_set_can_create_groups', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0590_alter_realm_can_create_groups'
    ) THEN
        ALTER TABLE zulip.zerver_realm ALTER COLUMN can_create_groups_id SET NOT NULL;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0590_alter_realm_can_create_groups', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0591_realm_add_can_manage_all_groups'
    ) THEN
        ALTER TABLE zulip.zerver_realm ADD COLUMN can_manage_all_groups_id bigint,
            ADD CONSTRAINT zerver_realm_can_manage_all_group_76b03cf7_fk_zerver_us
                FOREIGN KEY (can_manage_all_groups_id) REFERENCES zulip.zerver_usergroup (id) DEFERRABLE INITIALLY DEFERRED;
        CREATE INDEX zerver_realm_can_manage_all_groups_id_76b03cf7 ON zulip.zerver_realm (can_manage_all_groups_id);
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0591_realm_add_can_manage_all_groups', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0592_set_can_manage_all_groups'
    ) THEN
        UPDATE zulip.zerver_realm AS realm SET can_manage_all_groups_id = named.usergroup_ptr_id
        FROM zulip.zerver_namedusergroup AS named
        WHERE realm.can_manage_all_groups_id IS NULL AND named.realm_id = realm.id AND named.is_system_group
            AND named.name = legacy_groups[realm.user_group_edit_policy];
        SET CONSTRAINTS ALL IMMEDIATE;
        SET CONSTRAINTS ALL DEFERRED;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0592_set_can_manage_all_groups', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0593_alter_realm_manage_all_groups'
    ) THEN
        ALTER TABLE zulip.zerver_realm ALTER COLUMN can_manage_all_groups_id SET NOT NULL;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0593_alter_realm_manage_all_groups', clock_timestamp());
    END IF;

    ALTER TABLE zulip.zerver_realm DROP COLUMN user_group_edit_policy;
    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0594_remove_realm_user_group_edit_policy', clock_timestamp());
END
$upgrade$;
