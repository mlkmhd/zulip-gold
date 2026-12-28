LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

DO $upgrade$
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND (substring(name FROM '^[0-9]{4}') BETWEEN '0610' AND '0621'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0623' AND '0638'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0640' AND '0822')
    ) THEN
        RETURN;
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0606_remove_realm_add_custom_emoji_policy'
    ) THEN
        RAISE EXCEPTION 'Missing prerequisite zerver migration 0606_remove_realm_add_custom_emoji_policy';
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0607_namedusergroup_add_can_leave_group'
    ) THEN
        ALTER TABLE zulip.zerver_namedusergroup ADD COLUMN can_leave_group_id bigint,
            ADD CONSTRAINT zerver_namedusergrou_can_leave_group_id_389c15f4_fk_zerver_us
                FOREIGN KEY (can_leave_group_id) REFERENCES zulip.zerver_usergroup (id)
                DEFERRABLE INITIALLY DEFERRED;
        CREATE INDEX zerver_namedusergroup_can_leave_group_id_389c15f4
            ON zulip.zerver_namedusergroup (can_leave_group_id);
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0607_namedusergroup_add_can_leave_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0608_set_default_for_can_leave_group'
    ) THEN
        UPDATE zulip.zerver_namedusergroup AS target SET can_leave_group_id = everyone.usergroup_ptr_id
        FROM zulip.zerver_namedusergroup AS everyone
        WHERE everyone.realm_id = target.realm_id AND everyone.is_system_group AND everyone.name = 'role:everyone'
            AND target.can_leave_group_id IS NULL;
        SET CONSTRAINTS ALL IMMEDIATE;
        SET CONSTRAINTS ALL DEFERRED;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0608_set_default_for_can_leave_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0609_alter_namedusergroup_can_leave_group'
    ) THEN
        ALTER TABLE zulip.zerver_namedusergroup ALTER COLUMN can_leave_group_id SET NOT NULL;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0609_alter_namedusergroup_can_leave_group', clock_timestamp());
    END IF;

    INSERT INTO zulip.zerver_onboardingstep (user_id, onboarding_step, timestamp)
    SELECT DISTINCT user_profile_id, 'intro_resolve_topic', statement_timestamp()
    FROM zulip.zerver_useractivity WHERE query = 'update_message_backend'
    ON CONFLICT (user_id, onboarding_step) DO NOTHING;
    SET CONSTRAINTS ALL IMMEDIATE;
    SET CONSTRAINTS ALL DEFERRED;
    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0610_mark_introduce_resolve_topic_modal_as_read', clock_timestamp());
END
$upgrade$;
