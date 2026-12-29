LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

DO $upgrade$
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND (name = '0001_squashed_0569'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0540' AND '0575'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0577' AND '0621'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0623' AND '0638'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0640' AND '0822')
    ) THEN
        RETURN;
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0535_remove_realm_create_public_stream_policy'
    ) THEN
        RAISE EXCEPTION 'Missing prerequisite zerver migration 0535_remove_realm_create_public_stream_policy';
    END IF;

    IF NOT EXISTS (SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0536_add_message_type') THEN
        ALTER TABLE zulip.zerver_message ADD COLUMN type smallint DEFAULT 1 NOT NULL
            CONSTRAINT zerver_message_type_check CHECK (type >= 0);
        ALTER TABLE zulip.zerver_archivedmessage ADD COLUMN type smallint DEFAULT 1 NOT NULL
            CONSTRAINT zerver_archivedmessage_type_check CHECK (type >= 0);
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0536_add_message_type', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0537_realm_can_create_private_channel_group'
    ) THEN
        ALTER TABLE zulip.zerver_realm ADD COLUMN can_create_private_channel_group_id bigint
            CONSTRAINT zerver_realm_can_create_private_c_ba294d86_fk_zerver_us
            REFERENCES zulip.zerver_usergroup(id) DEFERRABLE INITIALLY DEFERRED;
        CREATE INDEX zerver_realm_can_create_private_channel_group_id_ba294d86
            ON zulip.zerver_realm (can_create_private_channel_group_id);
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0537_realm_can_create_private_channel_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0538_set_can_create_private_channel_group'
    ) THEN
        UPDATE zulip.zerver_realm AS realm
        SET can_create_private_channel_group_id = kind.usergroup_ptr_id
        FROM zulip.zerver_namedusergroup AS kind
        WHERE realm.can_create_private_channel_group_id IS NULL
          AND kind.realm_id = realm.id AND kind.is_system_group
          AND kind.name = CASE realm.create_private_stream_policy
              WHEN 1 THEN 'role:members' WHEN 2 THEN 'role:administrators'
              WHEN 3 THEN 'role:fullmembers' WHEN 4 THEN 'role:moderators'
          END;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0538_set_can_create_private_channel_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0539_alter_realm_can_create_private_channel_group'
    ) THEN
        SET CONSTRAINTS ALL IMMEDIATE;
        SET CONSTRAINTS ALL DEFERRED;
        ALTER TABLE zulip.zerver_realm ALTER COLUMN can_create_private_channel_group_id SET NOT NULL;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0539_alter_realm_can_create_private_channel_group', clock_timestamp());
    END IF;

    ALTER TABLE zulip.zerver_realm DROP COLUMN create_private_stream_policy;
    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0540_remove_realm_create_private_stream_policy', clock_timestamp());
END
$upgrade$;
