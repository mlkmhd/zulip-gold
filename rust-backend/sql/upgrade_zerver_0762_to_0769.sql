LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

DO $upgrade$
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND substring(name FROM '^[0-9]{4}') BETWEEN '0769' AND '0822'
    ) THEN
        RETURN;
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0763_migrate_realms_using_y_rating_to_use_a_g_rating_for_giphy'
    ) THEN
        IF NOT EXISTS (
            SELECT FROM zulip.django_migrations WHERE app = 'zerver'
            AND name = '0762_realm_owner_full_content_access'
        ) THEN
            RAISE EXCEPTION 'Missing prerequisite zerver migration 0762_realm_owner_full_content_access';
        END IF;

        UPDATE zulip.zerver_realm SET giphy_rating = giphy_rating - 1 WHERE giphy_rating >= 2;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0763_migrate_realms_using_y_rating_to_use_a_g_rating_for_giphy', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0764_stream_can_create_topic_group'
    ) THEN
        ALTER TABLE zulip.zerver_stream ADD COLUMN can_create_topic_group_id bigint;
        ALTER TABLE zulip.zerver_stream ADD CONSTRAINT zerver_stream_can_create_topic_gro_911df775_fk_zerver_us
            FOREIGN KEY (can_create_topic_group_id) REFERENCES zulip.zerver_usergroup(id) DEFERRABLE INITIALLY DEFERRED;
        CREATE INDEX zerver_stream_can_create_topic_group_id_911df775
            ON zulip.zerver_stream (can_create_topic_group_id);
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0764_stream_can_create_topic_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0765_set_default_can_create_topic_group'
    ) THEN
        UPDATE zulip.zerver_stream AS stream SET can_create_topic_group_id = (
            SELECT named.usergroup_ptr_id FROM zulip.zerver_namedusergroup AS named
            WHERE named.realm_id = stream.realm_id AND named.is_system_group AND named.name = 'role:everyone'
        ) WHERE stream.can_create_topic_group_id IS NULL;
        SET CONSTRAINTS ALL IMMEDIATE;
        SET CONSTRAINTS ALL DEFERRED;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0765_set_default_can_create_topic_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0766_alter_stream_can_create_topic_group'
    ) THEN
        ALTER TABLE zulip.zerver_stream ALTER COLUMN can_create_topic_group_id SET NOT NULL;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0766_alter_stream_can_create_topic_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0767_rename_zoom_token_to_video_call_provider_tokens'
    ) THEN
        ALTER TABLE zulip.zerver_userprofile ADD COLUMN third_party_api_state jsonb DEFAULT '{}'::jsonb NOT NULL;
        UPDATE zulip.zerver_userprofile SET third_party_api_state = jsonb_build_object('zoom', zoom_token)
        WHERE zoom_token IS NOT NULL;
        SET CONSTRAINTS ALL IMMEDIATE;
        SET CONSTRAINTS ALL DEFERRED;
        ALTER TABLE zulip.zerver_userprofile DROP COLUMN zoom_token;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0767_rename_zoom_token_to_video_call_provider_tokens', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0768_realmauditlog_scrubbed'
    ) THEN
        ALTER TABLE zulip.zerver_realmauditlog ADD COLUMN scrubbed boolean DEFAULT false NOT NULL;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0768_realmauditlog_scrubbed', clock_timestamp());
    END IF;

    UPDATE zulip.zerver_customprofilefield SET name = 'X username', field_data = '{"subtype":"x"}'
    WHERE name = 'Twitter username' AND field_type = 7 AND field_data = '{"subtype":"twitter"}';
    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0769_rename_profile_field_twitter_to_x', clock_timestamp());
END
$upgrade$;
