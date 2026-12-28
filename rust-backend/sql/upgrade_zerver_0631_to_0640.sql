LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

DO $upgrade$
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND substring(name FROM '^[0-9]{4}') BETWEEN '0640' AND '0822'
    ) THEN
        RETURN;
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0631_stream_is_recently_active'
    ) THEN
        RAISE EXCEPTION 'Missing prerequisite zerver migration 0631_stream_is_recently_active';
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0632_preregistrationrealm_data_import_metadata'
    ) THEN
        ALTER TABLE zulip.zerver_preregistrationrealm ADD COLUMN data_import_metadata jsonb NOT NULL DEFAULT '{}';
        ALTER TABLE zulip.zerver_preregistrationrealm ALTER COLUMN data_import_metadata DROP DEFAULT;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0632_preregistrationrealm_data_import_metadata', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0633_namedusergroup_can_remove_members_group'
    ) THEN
        ALTER TABLE zulip.zerver_namedusergroup ADD COLUMN can_remove_members_group_id bigint,
            ADD CONSTRAINT zerver_namedusergrou_can_remove_members_g_28ef9252_fk_zerver_us
                FOREIGN KEY (can_remove_members_group_id) REFERENCES zulip.zerver_usergroup (id)
                DEFERRABLE INITIALLY DEFERRED;
        CREATE INDEX zerver_namedusergroup_can_remove_members_group_id_28ef9252
            ON zulip.zerver_namedusergroup (can_remove_members_group_id);
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0633_namedusergroup_can_remove_members_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0634_set_default_for_can_remove_members_group'
    ) THEN
        UPDATE zulip.zerver_namedusergroup AS target SET can_remove_members_group_id = nobody.usergroup_ptr_id
        FROM zulip.zerver_namedusergroup AS nobody
        WHERE target.can_remove_members_group_id IS NULL AND nobody.realm_id = target.realm_id
            AND nobody.is_system_group AND nobody.name = 'role:nobody';
        SET CONSTRAINTS ALL IMMEDIATE;
        SET CONSTRAINTS ALL DEFERRED;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0634_set_default_for_can_remove_members_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0635_alter_namedusergroup_can_remove_members_group'
    ) THEN
        ALTER TABLE zulip.zerver_namedusergroup ALTER COLUMN can_remove_members_group_id SET NOT NULL;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0635_alter_namedusergroup_can_remove_members_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0636_streams_add_can_administer_channel_group'
    ) THEN
        ALTER TABLE zulip.zerver_stream ADD COLUMN can_administer_channel_group_id bigint,
            ADD CONSTRAINT zerver_stream_can_administer_chann_6d9b6d1a_fk_zerver_us
                FOREIGN KEY (can_administer_channel_group_id) REFERENCES zulip.zerver_usergroup (id)
                DEFERRABLE INITIALLY DEFERRED;
        CREATE INDEX zerver_stream_can_administer_channel_group_id_6d9b6d1a
            ON zulip.zerver_stream (can_administer_channel_group_id);
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0636_streams_add_can_administer_channel_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0637_set_default_for_can_administer_channel_group'
    ) THEN
        UPDATE zulip.zerver_stream AS channel SET can_administer_channel_group_id = nobody.usergroup_ptr_id
        FROM zulip.zerver_namedusergroup AS nobody
        WHERE channel.can_administer_channel_group_id IS NULL AND nobody.realm_id = channel.realm_id
            AND nobody.is_system_group AND nobody.name = 'role:nobody';
        SET CONSTRAINTS ALL IMMEDIATE;
        SET CONSTRAINTS ALL DEFERRED;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0637_set_default_for_can_administer_channel_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0638_alter_stream_can_administer_channel_group'
    ) THEN
        ALTER TABLE zulip.zerver_stream ALTER COLUMN can_administer_channel_group_id SET NOT NULL;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0638_alter_stream_can_administer_channel_group', clock_timestamp());
    END IF;

    -- This locale migration could already have been applied on the 9.x branch.
    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0639_zh_hant_tw_rename'
    ) THEN
        UPDATE zulip.zerver_userprofile SET default_language = 'zh-tw' WHERE default_language = 'zh-hant';
        UPDATE zulip.zerver_preregistrationrealm SET default_language = 'zh-tw' WHERE default_language = 'zh-hant';
        UPDATE zulip.zerver_realm SET default_language = 'zh-tw' WHERE default_language = 'zh-hant';
        SET CONSTRAINTS ALL IMMEDIATE;
        SET CONSTRAINTS ALL DEFERRED;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0639_zh_hant_tw_rename', clock_timestamp());
    END IF;

    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0640_merge_20241211_1953', clock_timestamp());
END
$upgrade$;
