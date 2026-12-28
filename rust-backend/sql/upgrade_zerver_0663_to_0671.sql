LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

DO $upgrade$
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND substring(name FROM '^[0-9]{4}') BETWEEN '0671' AND '0822'
    ) THEN
        RETURN;
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0663_realm_enable_guest_user_dm_warning'
    ) THEN
        RAISE EXCEPTION 'Missing prerequisite zerver migration 0663_realm_enable_guest_user_dm_warning';
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0664_realm_can_summarize_topics_group'
    ) THEN
        ALTER TABLE zulip.zerver_realm ADD COLUMN can_summarize_topics_group_id bigint,
            ADD CONSTRAINT zerver_realm_can_summarize_topics_0c954718_fk_zerver_us
                FOREIGN KEY (can_summarize_topics_group_id) REFERENCES zulip.zerver_usergroup (id)
                DEFERRABLE INITIALLY DEFERRED;
        CREATE INDEX zerver_realm_can_summarize_topics_group_id_0c954718
            ON zulip.zerver_realm (can_summarize_topics_group_id);
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0664_realm_can_summarize_topics_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0665_set_default_for_can_summarize_topics_group'
    ) THEN
        UPDATE zulip.zerver_realm AS realm SET can_summarize_topics_group_id = named.usergroup_ptr_id
        FROM zulip.zerver_namedusergroup AS named
        WHERE realm.can_summarize_topics_group_id IS NULL AND named.realm_id = realm.id
            AND named.is_system_group AND named.name = 'role:everyone';
        SET CONSTRAINTS ALL IMMEDIATE;
        SET CONSTRAINTS ALL DEFERRED;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0665_set_default_for_can_summarize_topics_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0666_alter_realm_can_summarize_topics_group'
    ) THEN
        ALTER TABLE zulip.zerver_realm ALTER COLUMN can_summarize_topics_group_id SET NOT NULL;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0666_alter_realm_can_summarize_topics_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0667_realmuserdefault_hide_ai_features_and_more'
    ) THEN
        ALTER TABLE zulip.zerver_realmuserdefault ADD COLUMN hide_ai_features boolean DEFAULT false NOT NULL;
        ALTER TABLE zulip.zerver_realmuserdefault ALTER COLUMN hide_ai_features DROP DEFAULT;
        ALTER TABLE zulip.zerver_userprofile ADD COLUMN hide_ai_features boolean DEFAULT false NOT NULL;
        ALTER TABLE zulip.zerver_userprofile ALTER COLUMN hide_ai_features DROP DEFAULT;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0667_realmuserdefault_hide_ai_features_and_more', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0668_realm_can_mention_many_users_group'
    ) THEN
        ALTER TABLE zulip.zerver_realm ADD COLUMN can_mention_many_users_group_id bigint,
            ADD CONSTRAINT zerver_realm_can_mention_many_use_f23d5db8_fk_zerver_us
                FOREIGN KEY (can_mention_many_users_group_id) REFERENCES zulip.zerver_usergroup (id)
                DEFERRABLE INITIALLY DEFERRED;
        CREATE INDEX zerver_realm_can_mention_many_users_group_id_f23d5db8
            ON zulip.zerver_realm (can_mention_many_users_group_id);
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0668_realm_can_mention_many_users_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0669_set_default_value_for_can_mention_many_users_group'
    ) THEN
        UPDATE zulip.zerver_realm AS realm SET can_mention_many_users_group_id = named.usergroup_ptr_id
        FROM zulip.zerver_namedusergroup AS named
        JOIN (VALUES (1, 'role:everyone'), (2, 'role:members'), (3, 'role:fullmembers'),
                     (5, 'role:administrators'), (6, 'role:nobody'), (7, 'role:moderators')) AS policies(value, name)
            USING (name)
        WHERE realm.can_mention_many_users_group_id IS NULL AND named.realm_id = realm.id
            AND named.is_system_group AND policies.value = realm.wildcard_mention_policy;
        SET CONSTRAINTS ALL IMMEDIATE;
        SET CONSTRAINTS ALL DEFERRED;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0669_set_default_value_for_can_mention_many_users_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0670_alter_realm_can_mention_many_users_group'
    ) THEN
        ALTER TABLE zulip.zerver_realm ALTER COLUMN can_mention_many_users_group_id SET NOT NULL;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0670_alter_realm_can_mention_many_users_group', clock_timestamp());
    END IF;

    ALTER TABLE zulip.zerver_realm DROP COLUMN wildcard_mention_policy;
    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0671_remove_realm_wildcard_mention_policy', clock_timestamp());
END
$upgrade$;
