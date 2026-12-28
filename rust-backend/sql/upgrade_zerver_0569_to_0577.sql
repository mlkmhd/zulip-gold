LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

DO $upgrade$
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND (substring(name FROM '^[0-9]{4}') BETWEEN '0577' AND '0621'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0623' AND '0638'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0640' AND '0822')
    ) THEN
        RETURN;
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
            AND name IN ('0569_remove_userprofile_tutorial_status', '0001_squashed_0569')
    ) THEN
        RAISE EXCEPTION 'Missing prerequisite zerver migration 0569_remove_userprofile_tutorial_status';
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0570_namedusergroup_can_manage_group'
    ) THEN
        ALTER TABLE zulip.zerver_namedusergroup ADD COLUMN can_manage_group_id bigint,
            ADD CONSTRAINT zerver_namedusergrou_can_manage_group_id_32c7cdf2_fk_zerver_us
                FOREIGN KEY (can_manage_group_id) REFERENCES zulip.zerver_usergroup (id) DEFERRABLE INITIALLY DEFERRED;
        CREATE INDEX zerver_namedusergroup_can_manage_group_id_32c7cdf2
            ON zulip.zerver_namedusergroup (can_manage_group_id);
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0570_namedusergroup_can_manage_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0571_set_default_for_can_manage_group'
    ) THEN
        UPDATE zulip.zerver_namedusergroup AS target SET can_manage_group_id = nobody.usergroup_ptr_id
        FROM zulip.zerver_namedusergroup AS nobody
        WHERE nobody.realm_id = target.realm_id AND nobody.is_system_group AND nobody.name = 'role:nobody'
            AND target.can_manage_group_id IS NULL;
        SET CONSTRAINTS ALL IMMEDIATE;
        SET CONSTRAINTS ALL DEFERRED;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0571_set_default_for_can_manage_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0572_alter_usergroup_can_manage_group'
    ) THEN
        ALTER TABLE zulip.zerver_namedusergroup ALTER COLUMN can_manage_group_id SET NOT NULL;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0572_alter_usergroup_can_manage_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0573_directmessagegroup_group_size'
    ) THEN
        ALTER TABLE zulip.zerver_huddle ADD COLUMN group_size integer;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0573_directmessagegroup_group_size', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0574_backfill_directmessagegroup_group_size'
    ) THEN
        UPDATE zulip.zerver_huddle AS target SET group_size = (
            SELECT count(*)::integer FROM zulip.zerver_subscription AS subscription
            WHERE subscription.recipient_id = target.recipient_id
        )
        WHERE target.group_size IS NULL AND target.recipient_id IS NOT NULL;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0574_backfill_directmessagegroup_group_size', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0575_alter_directmessagegroup_group_size'
    ) THEN
        ALTER TABLE zulip.zerver_huddle ALTER COLUMN group_size SET NOT NULL;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0575_alter_directmessagegroup_group_size', clock_timestamp());
    END IF;

    -- The same upgrade transaction applies the shared 0576 and 0622 image backfill.
    INSERT INTO zulip.django_migrations (app, name, applied)
    SELECT 'zerver', '0576_backfill_imageattachment', clock_timestamp()
    WHERE NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0576_backfill_imageattachment'
    );
    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0577_merge_20240829_0153', clock_timestamp());
END
$upgrade$;
