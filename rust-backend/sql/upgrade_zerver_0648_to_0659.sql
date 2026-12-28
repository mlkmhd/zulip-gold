LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

DO $upgrade$
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND substring(name FROM '^[0-9]{4}') BETWEEN '0659' AND '0822'
    ) THEN
        RETURN;
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0648_remove_stream_stream_post_policy'
    ) THEN
        RAISE EXCEPTION 'Missing prerequisite zerver migration 0648_remove_stream_stream_post_policy';
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0649_realm_can_add_subscribers_group'
    ) THEN
        ALTER TABLE zulip.zerver_realm ADD COLUMN can_add_subscribers_group_id bigint,
            ADD CONSTRAINT zerver_realm_can_add_subscribers__a48fb661_fk_zerver_us
                FOREIGN KEY (can_add_subscribers_group_id) REFERENCES zulip.zerver_usergroup (id)
                DEFERRABLE INITIALLY DEFERRED;
        CREATE INDEX zerver_realm_can_add_subscribers_group_id_a48fb661
            ON zulip.zerver_realm (can_add_subscribers_group_id);
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0649_realm_can_add_subscribers_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0650_set_default_for_realm_can_add_subscribers_group'
    ) THEN
        UPDATE zulip.zerver_realm AS realm SET can_add_subscribers_group_id = named.usergroup_ptr_id
        FROM zulip.zerver_namedusergroup AS named
        JOIN (VALUES (1, 'role:members'), (2, 'role:administrators'),
                     (3, 'role:fullmembers'), (4, 'role:moderators')) AS policies(value, name) USING (name)
        WHERE realm.can_add_subscribers_group_id IS NULL AND named.realm_id = realm.id
            AND named.is_system_group AND realm.invite_to_stream_policy = policies.value;
        SET CONSTRAINTS ALL IMMEDIATE;
        SET CONSTRAINTS ALL DEFERRED;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0650_set_default_for_realm_can_add_subscribers_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0651_alter_realm_can_add_subscribers_group'
    ) THEN
        ALTER TABLE zulip.zerver_realm ALTER COLUMN can_add_subscribers_group_id SET NOT NULL;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0651_alter_realm_can_add_subscribers_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0652_remove_realm_invite_to_stream_policy'
    ) THEN
        ALTER TABLE zulip.zerver_realm DROP COLUMN invite_to_stream_policy;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0652_remove_realm_invite_to_stream_policy', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0653_stream_can_add_subscribers_group'
    ) THEN
        ALTER TABLE zulip.zerver_stream ADD COLUMN can_add_subscribers_group_id bigint,
            ADD CONSTRAINT zerver_stream_can_add_subscribers__7b78ce53_fk_zerver_us
                FOREIGN KEY (can_add_subscribers_group_id) REFERENCES zulip.zerver_usergroup (id)
                DEFERRABLE INITIALLY DEFERRED;
        CREATE INDEX zerver_stream_can_add_subscribers_group_id_7b78ce53
            ON zulip.zerver_stream (can_add_subscribers_group_id);
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0653_stream_can_add_subscribers_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0654_set_default_for_stream_can_add_subscribers_group'
    ) THEN
        UPDATE zulip.zerver_stream AS stream SET can_add_subscribers_group_id = named.usergroup_ptr_id
        FROM zulip.zerver_namedusergroup AS named
        WHERE stream.can_add_subscribers_group_id IS NULL AND named.realm_id = stream.realm_id
            AND named.is_system_group AND named.name = 'role:nobody';
        SET CONSTRAINTS ALL IMMEDIATE;
        SET CONSTRAINTS ALL DEFERRED;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0654_set_default_for_stream_can_add_subscribers_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0655_alter_stream_can_add_subscribers_group'
    ) THEN
        ALTER TABLE zulip.zerver_stream ALTER COLUMN can_add_subscribers_group_id SET NOT NULL;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0655_alter_stream_can_add_subscribers_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0656_realm_can_create_bots_group_and_more'
    ) THEN
        ALTER TABLE zulip.zerver_realm ADD COLUMN can_create_bots_group_id bigint,
            ADD COLUMN can_create_write_only_bots_group_id bigint,
            ADD CONSTRAINT zerver_realm_can_create_bots_grou_f031e505_fk_zerver_us
                FOREIGN KEY (can_create_bots_group_id) REFERENCES zulip.zerver_usergroup (id)
                DEFERRABLE INITIALLY DEFERRED,
            ADD CONSTRAINT zerver_realm_can_create_write_onl_db352a71_fk_zerver_us
                FOREIGN KEY (can_create_write_only_bots_group_id) REFERENCES zulip.zerver_usergroup (id)
                DEFERRABLE INITIALLY DEFERRED;
        CREATE INDEX zerver_realm_can_create_bots_group_id_f031e505 ON zulip.zerver_realm (can_create_bots_group_id);
        CREATE INDEX zerver_realm_can_create_write_only_bots_group_id_db352a71
            ON zulip.zerver_realm (can_create_write_only_bots_group_id);
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0656_realm_can_create_bots_group_and_more', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0657_set_default_value_for_can_create_bots_group_and_more'
    ) THEN
        UPDATE zulip.zerver_realm AS realm SET can_create_bots_group_id = named.usergroup_ptr_id
        FROM zulip.zerver_namedusergroup AS named
        JOIN (VALUES (1, 'role:members'), (2, 'role:administrators'), (3, 'role:administrators'))
            AS policies(value, name) USING (name)
        WHERE realm.can_create_bots_group_id IS NULL AND named.realm_id = realm.id
            AND named.is_system_group AND realm.bot_creation_policy = policies.value;
        UPDATE zulip.zerver_realm AS realm SET can_create_write_only_bots_group_id = named.usergroup_ptr_id
        FROM zulip.zerver_namedusergroup AS named
        JOIN (VALUES (1, 'role:members'), (2, 'role:members'), (3, 'role:administrators'))
            AS policies(value, name) USING (name)
        WHERE realm.can_create_write_only_bots_group_id IS NULL AND named.realm_id = realm.id
            AND named.is_system_group AND realm.bot_creation_policy = policies.value;
        SET CONSTRAINTS ALL IMMEDIATE;
        SET CONSTRAINTS ALL DEFERRED;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0657_set_default_value_for_can_create_bots_group_and_more', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0658_alter_realm_can_create_bots_group_and_more'
    ) THEN
        ALTER TABLE zulip.zerver_realm ALTER COLUMN can_create_bots_group_id SET NOT NULL,
            ALTER COLUMN can_create_write_only_bots_group_id SET NOT NULL;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0658_alter_realm_can_create_bots_group_and_more', clock_timestamp());
    END IF;

    ALTER TABLE zulip.zerver_realm DROP COLUMN bot_creation_policy;
    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0659_remove_realm_bot_creation_policy', clock_timestamp());
END
$upgrade$;
