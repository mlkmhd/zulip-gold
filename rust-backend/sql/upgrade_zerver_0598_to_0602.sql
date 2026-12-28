LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

DO $upgrade$
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND (substring(name FROM '^[0-9]{4}') BETWEEN '0602' AND '0621'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0623' AND '0638'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0640' AND '0822')
    ) THEN
        RETURN;
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0598_alter_namedusergroup_can_join_group'
    ) THEN
        RAISE EXCEPTION 'Missing prerequisite zerver migration 0598_alter_namedusergroup_can_join_group';
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0599_namedusergroup_add_can_add_members_group'
    ) THEN
        ALTER TABLE zulip.zerver_namedusergroup ADD COLUMN can_add_members_group_id bigint,
            ADD CONSTRAINT zerver_namedusergrou_can_add_members_grou_0767fb27_fk_zerver_us
                FOREIGN KEY (can_add_members_group_id) REFERENCES zulip.zerver_usergroup (id)
                DEFERRABLE INITIALLY DEFERRED;
        CREATE INDEX zerver_namedusergroup_can_add_members_group_id_0767fb27
            ON zulip.zerver_namedusergroup (can_add_members_group_id);
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0599_namedusergroup_add_can_add_members_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0600_set_default_for_can_add_members_group'
    ) THEN
        UPDATE zulip.zerver_namedusergroup AS target SET can_add_members_group_id =
            CASE WHEN configured.name = 'role:members' THEN target.usergroup_ptr_id
                 ELSE allowed.usergroup_ptr_id END
        FROM zulip.zerver_realm AS realm
        LEFT JOIN zulip.zerver_namedusergroup AS configured ON configured.usergroup_ptr_id = realm.can_manage_all_groups_id
        LEFT JOIN zulip.zerver_namedusergroup AS allowed ON allowed.realm_id = realm.id AND allowed.is_system_group
            AND allowed.name = CASE configured.name WHEN 'role:owners' THEN 'role:owners'
                WHEN 'role:administrators' THEN 'role:administrators' ELSE 'role:moderators' END
        WHERE target.realm_id = realm.id AND target.can_add_members_group_id IS NULL;
        SET CONSTRAINTS ALL IMMEDIATE;
        SET CONSTRAINTS ALL DEFERRED;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0600_set_default_for_can_add_members_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0601_alter_namedusergroup_can_add_members_group'
    ) THEN
        ALTER TABLE zulip.zerver_namedusergroup ALTER COLUMN can_add_members_group_id SET NOT NULL;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0601_alter_namedusergroup_can_add_members_group', clock_timestamp());
    END IF;

    IF EXISTS (SELECT FROM zulip.zerver_namedusergroup) THEN
        UPDATE zulip.zerver_realm AS realm SET can_manage_all_groups_id = (
            SELECT admin.usergroup_ptr_id FROM zulip.zerver_namedusergroup AS admin
            WHERE admin.realm_id = realm.id AND admin.is_system_group AND admin.name = 'role:administrators'
        );
        SET CONSTRAINTS ALL IMMEDIATE;
        SET CONSTRAINTS ALL DEFERRED;
    END IF;
    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0602_remap_can_manage_all_groups', clock_timestamp());
END
$upgrade$;
