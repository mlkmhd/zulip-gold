LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

DO $upgrade$
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND substring(name FROM '^[0-9]{4}') BETWEEN '0689' AND '0822'
    ) THEN
        RETURN;
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0684_remove_userprofile_is_billing_admin'
    ) THEN
        RAISE EXCEPTION 'Missing prerequisite zerver migration 0684_remove_userprofile_is_billing_admin';
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0685_remove_realmuserdefault_dense_mode_and_more'
    ) THEN
        ALTER TABLE zulip.zerver_realmuserdefault DROP COLUMN dense_mode;
        ALTER TABLE zulip.zerver_userprofile DROP COLUMN dense_mode;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0685_remove_realmuserdefault_dense_mode_and_more', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0686_realm_can_resolve_topics_group'
    ) THEN
        ALTER TABLE zulip.zerver_realm ADD COLUMN can_resolve_topics_group_id bigint,
            ADD CONSTRAINT zerver_realm_can_resolve_topics_g_24551ba1_fk_zerver_us
                FOREIGN KEY (can_resolve_topics_group_id) REFERENCES zulip.zerver_usergroup (id)
                DEFERRABLE INITIALLY DEFERRED;
        CREATE INDEX zerver_realm_can_resolve_topics_group_id_24551ba1
            ON zulip.zerver_realm (can_resolve_topics_group_id);
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0686_realm_can_resolve_topics_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0687_set_default_value_for_can_resolve_topics_group'
    ) THEN
        UPDATE zulip.zerver_realm AS realm SET can_resolve_topics_group_id = named.usergroup_ptr_id
        FROM zulip.zerver_namedusergroup AS named
        WHERE realm.can_resolve_topics_group_id IS NULL
            AND named.usergroup_ptr_id = realm.can_move_messages_between_topics_group_id;

        -- Each anonymous group represents one setting and must have its own membership.
        WITH copies AS MATERIALIZED (
            SELECT id AS realm_id, can_move_messages_between_topics_group_id AS original,
                   nextval(pg_catalog.pg_get_serial_sequence('zulip.zerver_usergroup', 'id')) AS replacement
            FROM zulip.zerver_realm WHERE can_resolve_topics_group_id IS NULL
        ), groups AS (
            INSERT INTO zulip.zerver_usergroup (id, realm_id)
            SELECT replacement, realm_id FROM copies RETURNING id
        ), copied_users AS (
            INSERT INTO zulip.zerver_usergroupmembership (user_group_id, user_profile_id)
            SELECT groups.id, membership.user_profile_id
            FROM copies JOIN groups ON groups.id = copies.replacement
            JOIN zulip.zerver_usergroupmembership AS membership ON membership.user_group_id = copies.original
        ), copied_subgroups AS (
            INSERT INTO zulip.zerver_groupgroupmembership (supergroup_id, subgroup_id)
            SELECT groups.id, membership.subgroup_id
            FROM copies JOIN groups ON groups.id = copies.replacement
            JOIN zulip.zerver_groupgroupmembership AS membership ON membership.supergroup_id = copies.original
        )
        UPDATE zulip.zerver_realm AS realm SET can_resolve_topics_group_id = groups.id
        FROM copies JOIN groups ON groups.id = copies.replacement WHERE realm.id = copies.realm_id;

        SET CONSTRAINTS ALL IMMEDIATE;
        SET CONSTRAINTS ALL DEFERRED;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0687_set_default_value_for_can_resolve_topics_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0688_alter_realm_can_resolve_topics_group'
    ) THEN
        ALTER TABLE zulip.zerver_realm ALTER COLUMN can_resolve_topics_group_id SET NOT NULL;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0688_alter_realm_can_resolve_topics_group', clock_timestamp());
    END IF;

    INSERT INTO zulip.zerver_onboardingstep (user_id, onboarding_step, timestamp)
    SELECT profile.id, 'navigation_tour_video', statement_timestamp() FROM zulip.zerver_userprofile AS profile
    WHERE profile.id > 0 AND NOT profile.is_bot AND NOT profile.is_mirror_dummy
        AND NOT EXISTS (SELECT FROM zulip.zerver_onboardingstep AS step
            WHERE step.user_id = profile.id AND step.onboarding_step = 'navigation_tour_video');
    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0689_mark_navigation_tour_video_as_read', clock_timestamp());
END
$upgrade$;
