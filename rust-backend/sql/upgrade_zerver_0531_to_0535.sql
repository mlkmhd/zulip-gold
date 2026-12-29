LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

DO $upgrade$
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND (name = '0001_squashed_0569'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0535' AND '0575'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0577' AND '0621'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0623' AND '0638'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0640' AND '0822')
    ) THEN
        RETURN;
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0531_convert_most_ids_to_bigints'
    ) THEN
        RAISE EXCEPTION 'Missing prerequisite zerver migration 0531_convert_most_ids_to_bigints';
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0532_realm_can_create_public_channel_group'
    ) THEN
        ALTER TABLE zulip.zerver_realm ADD COLUMN can_create_public_channel_group_id bigint
            CONSTRAINT zerver_realm_can_create_public_ch_6eb35b68_fk_zerver_us
            REFERENCES zulip.zerver_usergroup(id) DEFERRABLE INITIALLY DEFERRED;
        CREATE INDEX zerver_realm_can_create_public_channel_group_id_6eb35b68
            ON zulip.zerver_realm (can_create_public_channel_group_id);
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0532_realm_can_create_public_channel_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0533_set_can_create_public_channel_group'
    ) THEN
        UPDATE zulip.zerver_realm AS realm
        SET can_create_public_channel_group_id = (
            SELECT kind.usergroup_ptr_id
            FROM zulip.zerver_namedusergroup AS kind
            WHERE kind.realm_id = realm.id AND kind.is_system_group
              AND kind.name = CASE realm.create_public_stream_policy
                  WHEN 1 THEN 'role:members' WHEN 2 THEN 'role:administrators'
                  WHEN 3 THEN 'role:fullmembers' WHEN 4 THEN 'role:moderators'
              END
        )
        WHERE realm.can_create_public_channel_group_id IS NULL
          AND realm.create_public_stream_policy BETWEEN 1 AND 4;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0533_set_can_create_public_channel_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0534_alter_realm_can_create_public_channel_group'
    ) THEN
        SET CONSTRAINTS ALL IMMEDIATE;
        SET CONSTRAINTS ALL DEFERRED;
        ALTER TABLE zulip.zerver_realm ALTER COLUMN can_create_public_channel_group_id SET NOT NULL;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0534_alter_realm_can_create_public_channel_group', clock_timestamp());
    END IF;

    ALTER TABLE zulip.zerver_realm DROP COLUMN create_public_stream_policy;
    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0535_remove_realm_create_public_stream_policy', clock_timestamp());
END
$upgrade$;
