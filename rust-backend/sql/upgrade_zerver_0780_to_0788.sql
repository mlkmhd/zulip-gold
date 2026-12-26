LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

DO $upgrade$
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name IN (
            '0788_realmfilter_alternative_url_templates',
            '0789_add_external_auth_fields_to_preregistrationuser',
            '0790_backfill_update_recipient_type_of_personal_messages_to_dm_group',
            '0791_alter_archivedusermessage_user_profile_and_more',
            '0792_fix_animated_emoji_still_images',
            '0793_alter_directmessagegroup_huddle_hash_and_more',
            '0797_userprofile_is_deleted',
            '0798_remove_userprofile_recipient_and_personal_recipients',
            '0800_cleanup_case_mismatched_legacy_apns_tokens',
            '0803_delete_orphan_recipients_and_huddles',
            '0812_delete_inaccessible_user_topics'
        )
    ) THEN
        RETURN;
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations
        WHERE app = 'zerver' AND name = '0781_realm_image_thumbnail_size'
    ) THEN
        IF NOT EXISTS (
            SELECT FROM zulip.django_migrations
            WHERE app = 'zerver' AND name = '0780_delete_pushdevice'
        ) THEN
            RAISE EXCEPTION 'Missing prerequisite zerver migration 0780_delete_pushdevice';
        END IF;

        ALTER TABLE zulip.zerver_realm ADD COLUMN media_preview_size smallint DEFAULT 100 NOT NULL
            CONSTRAINT zerver_realm_media_preview_size_check CHECK (media_preview_size >= 0);
        ALTER TABLE zulip.zerver_realm ALTER COLUMN media_preview_size DROP DEFAULT;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0781_realm_image_thumbnail_size', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations
        WHERE app = 'zerver' AND name = '0782_delete_unused_anonymous_groups'
    ) THEN
        CALL pg_temp.zulip_delete_unused_anonymous_groups(false);
        -- Pending foreign key checks must finish before the workplace group FK is added.
        SET CONSTRAINTS ALL IMMEDIATE;
        SET CONSTRAINTS ALL DEFERRED;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0782_delete_unused_anonymous_groups', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations
        WHERE app = 'zerver' AND name = '0783_realmfilter_example_input'
    ) THEN
        ALTER TABLE zulip.zerver_realmfilter ADD COLUMN example_input text;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0783_realmfilter_example_input', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations
        WHERE app = 'zerver' AND name = '0784_realmfilter_reverse_template'
    ) THEN
        ALTER TABLE zulip.zerver_realmfilter ADD COLUMN reverse_template text;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0784_realmfilter_reverse_template', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations
        WHERE app = 'zerver' AND name = '0785_realm_workplace_users_group'
    ) THEN
        ALTER TABLE zulip.zerver_realm ADD COLUMN workplace_users_group_id bigint,
            ADD CONSTRAINT zerver_realm_workplace_users_grou_83201916_fk_zerver_us
            FOREIGN KEY (workplace_users_group_id) REFERENCES zulip.zerver_usergroup(id)
            DEFERRABLE INITIALLY DEFERRED;
        CREATE INDEX zerver_realm_workplace_users_group_id_83201916
            ON zulip.zerver_realm (workplace_users_group_id);
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0785_realm_workplace_users_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations
        WHERE app = 'zerver' AND name = '0786_set_default_for_workplace_users_group'
    ) THEN
        UPDATE zulip.zerver_realm AS realm
        SET workplace_users_group_id = (
            SELECT named.usergroup_ptr_id FROM zulip.zerver_namedusergroup AS named
            WHERE named.realm_id = realm.id AND named.name = 'role:everyone' AND named.is_system_group
        )
        WHERE realm.workplace_users_group_id IS NULL;
        SET CONSTRAINTS ALL IMMEDIATE;
        SET CONSTRAINTS ALL DEFERRED;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0786_set_default_for_workplace_users_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations
        WHERE app = 'zerver' AND name = '0787_alter_realm_workplace_users_group'
    ) THEN
        ALTER TABLE zulip.zerver_realm ALTER COLUMN workplace_users_group_id SET NOT NULL;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0787_alter_realm_workplace_users_group', clock_timestamp());
    END IF;

    ALTER TABLE zulip.zerver_realmfilter ADD COLUMN alternative_url_templates jsonb DEFAULT '[]'::jsonb NOT NULL;
    ALTER TABLE zulip.zerver_realmfilter ALTER COLUMN alternative_url_templates DROP DEFAULT;
    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0788_realmfilter_alternative_url_templates', clock_timestamp());
END
$upgrade$;
