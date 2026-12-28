LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

DO $upgrade$
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND substring(name FROM '^[0-9]{4}') BETWEEN '0716' AND '0822'
    ) THEN
        RETURN;
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0710_realm_topics_policy'
    ) THEN
        IF NOT EXISTS (
            SELECT FROM zulip.django_migrations WHERE app = 'zerver'
            AND name = '0709_navigationview'
        ) THEN
            RAISE EXCEPTION 'Missing prerequisite zerver migration 0709_navigationview';
        END IF;
        ALTER TABLE zulip.zerver_realm
            ADD COLUMN topics_policy smallint CHECK (topics_policy >= 0);
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0710_realm_topics_policy', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0711_set_default_value_for_realm_topics_policy'
    ) THEN
        UPDATE zulip.zerver_realm SET topics_policy = CASE WHEN mandatory_topics THEN 3 ELSE 2 END
        WHERE topics_policy IS NULL;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0711_set_default_value_for_realm_topics_policy', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0712_alter_realm_topics_policy'
    ) THEN
        UPDATE zulip.zerver_realm SET topics_policy = 2 WHERE topics_policy IS NULL;
        -- Earlier upgrades may have queued the realm's permission group checks.
        SET CONSTRAINTS ALL IMMEDIATE;
        SET CONSTRAINTS ALL DEFERRED;
        ALTER TABLE zulip.zerver_realm ALTER COLUMN topics_policy SET NOT NULL;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0712_alter_realm_topics_policy', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0713_remove_realm_mandatory_topics'
    ) THEN
        ALTER TABLE zulip.zerver_realm DROP COLUMN mandatory_topics;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0713_remove_realm_mandatory_topics', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0714_realm_can_set_topics_policy_group'
    ) THEN
        ALTER TABLE zulip.zerver_realm ADD COLUMN can_set_topics_policy_group_id bigint;
        ALTER TABLE zulip.zerver_realm ADD CONSTRAINT zerver_realm_can_set_topics_polic_f58aee2d_fk_zerver_us
            FOREIGN KEY (can_set_topics_policy_group_id) REFERENCES zulip.zerver_usergroup (id)
            DEFERRABLE INITIALLY DEFERRED;
        CREATE INDEX zerver_realm_can_set_topics_policy_group_id_f58aee2d
            ON zulip.zerver_realm (can_set_topics_policy_group_id);
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0714_realm_can_set_topics_policy_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0715_set_default_value_for_can_set_topics_policy_group'
    ) THEN
        UPDATE zulip.zerver_realm AS realm SET can_set_topics_policy_group_id = (
            SELECT named.usergroup_ptr_id FROM zulip.zerver_namedusergroup AS named
            WHERE named.name = 'role:members' AND named.is_system_group AND named.realm_id = realm.id
        ) WHERE realm.can_set_topics_policy_group_id IS NULL;
        SET CONSTRAINTS ALL IMMEDIATE;
        SET CONSTRAINTS ALL DEFERRED;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0715_set_default_value_for_can_set_topics_policy_group', clock_timestamp());
    END IF;

    ALTER TABLE zulip.zerver_realm ALTER COLUMN can_set_topics_policy_group_id SET NOT NULL;
    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0716_alter_realm_can_set_topics_policy_group', clock_timestamp());
END
$upgrade$;
