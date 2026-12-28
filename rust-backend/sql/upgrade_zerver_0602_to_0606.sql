LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

DO $upgrade$
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND (substring(name FROM '^[0-9]{4}') BETWEEN '0606' AND '0621'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0623' AND '0638'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0640' AND '0822')
    ) THEN
        RETURN;
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0602_remap_can_manage_all_groups'
    ) THEN
        RAISE EXCEPTION 'Missing prerequisite zerver migration 0602_remap_can_manage_all_groups';
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0603_realm_can_add_custom_emoji_group'
    ) THEN
        ALTER TABLE zulip.zerver_realm ADD COLUMN can_add_custom_emoji_group_id bigint,
            ADD CONSTRAINT zerver_realm_can_add_custom_emoji_b6f75c21_fk_zerver_us
                FOREIGN KEY (can_add_custom_emoji_group_id) REFERENCES zulip.zerver_usergroup (id)
                DEFERRABLE INITIALLY DEFERRED;
        CREATE INDEX zerver_realm_can_add_custom_emoji_group_id_b6f75c21
            ON zulip.zerver_realm (can_add_custom_emoji_group_id);
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0603_realm_can_add_custom_emoji_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0604_set_default_value_for_can_add_custom_emoji_group'
    ) THEN
        UPDATE zulip.zerver_realm AS realm SET can_add_custom_emoji_group_id = named.usergroup_ptr_id
        FROM zulip.zerver_namedusergroup AS named
        JOIN (VALUES (1, 'role:members'), (2, 'role:administrators'),
                     (3, 'role:fullmembers'), (4, 'role:moderators')) AS policies(value, name) USING (name)
        WHERE realm.can_add_custom_emoji_group_id IS NULL AND named.realm_id = realm.id
            AND named.is_system_group AND realm.add_custom_emoji_policy = policies.value;
        SET CONSTRAINTS ALL IMMEDIATE;
        SET CONSTRAINTS ALL DEFERRED;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0604_set_default_value_for_can_add_custom_emoji_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0605_alter_realm_can_add_custom_emoji_group'
    ) THEN
        ALTER TABLE zulip.zerver_realm ALTER COLUMN can_add_custom_emoji_group_id SET NOT NULL;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0605_alter_realm_can_add_custom_emoji_group', clock_timestamp());
    END IF;

    ALTER TABLE zulip.zerver_realm DROP COLUMN add_custom_emoji_policy;
    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0606_remove_realm_add_custom_emoji_policy', clock_timestamp());
END
$upgrade$;
