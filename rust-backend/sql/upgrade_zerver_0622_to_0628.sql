LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

DO $upgrade$
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND (substring(name FROM '^[0-9]{4}') BETWEEN '0628' AND '0638'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0640' AND '0822')
    ) THEN
        RETURN;
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0621_remove_realm_edit_topic_policy'
    ) OR NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0622_backfill_imageattachment_again'
    ) THEN
        RAISE EXCEPTION 'Missing prerequisite zerver migrations 0621 and 0622';
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0623_merge_20241030_1835'
    ) THEN
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0623_merge_20241030_1835', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0624_alter_realmexport_tarball_size_bytes'
    ) THEN
        ALTER TABLE zulip.zerver_realmexport ALTER COLUMN tarball_size_bytes TYPE bigint;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0624_alter_realmexport_tarball_size_bytes', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0625_realm_can_invite_users_group'
    ) THEN
        ALTER TABLE zulip.zerver_realm ADD COLUMN can_invite_users_group_id bigint,
            ADD CONSTRAINT zerver_realm_can_invite_users_gro_79a5cd08_fk_zerver_us
                FOREIGN KEY (can_invite_users_group_id) REFERENCES zulip.zerver_usergroup (id)
                DEFERRABLE INITIALLY DEFERRED;
        CREATE INDEX zerver_realm_can_invite_users_group_id_79a5cd08
            ON zulip.zerver_realm (can_invite_users_group_id);
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0625_realm_can_invite_users_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0626_set_default_value_for_can_invite_users_group'
    ) THEN
        UPDATE zulip.zerver_realm AS realm SET can_invite_users_group_id = named.usergroup_ptr_id
        FROM zulip.zerver_namedusergroup AS named
        JOIN (VALUES (1, 'role:members'), (2, 'role:administrators'), (3, 'role:fullmembers'),
                     (4, 'role:moderators'), (6, 'role:nobody')) AS policies(value, name) USING (name)
        WHERE realm.can_invite_users_group_id IS NULL AND named.realm_id = realm.id
            AND named.is_system_group AND realm.invite_to_realm_policy = policies.value;
        SET CONSTRAINTS ALL IMMEDIATE;
        SET CONSTRAINTS ALL DEFERRED;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0626_set_default_value_for_can_invite_users_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0627_alter_realm_can_invite_users_group'
    ) THEN
        ALTER TABLE zulip.zerver_realm ALTER COLUMN can_invite_users_group_id SET NOT NULL;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0627_alter_realm_can_invite_users_group', clock_timestamp());
    END IF;

    ALTER TABLE zulip.zerver_realm DROP COLUMN invite_to_realm_policy;
    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0628_remove_realm_invite_to_realm_policy', clock_timestamp());
END
$upgrade$;
