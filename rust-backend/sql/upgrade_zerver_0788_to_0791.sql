LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

DO $upgrade$
DECLARE
    old_index name;
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name IN (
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
        WHERE app = 'zerver' AND name = '0789_add_external_auth_fields_to_preregistrationuser'
    ) THEN
        IF NOT EXISTS (
            SELECT FROM zulip.django_migrations
            WHERE app = 'zerver' AND name = '0788_realmfilter_alternative_url_templates'
        ) THEN
            RAISE EXCEPTION 'Missing prerequisite zerver migration 0788_realmfilter_alternative_url_templates';
        END IF;

        ALTER TABLE zulip.zerver_preregistrationuser
            ADD COLUMN external_auth_id varchar(255),
            ADD COLUMN external_auth_method_name varchar(100);
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0789_add_external_auth_fields_to_preregistrationuser', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations
        WHERE app = 'zerver' AND name = '0790_backfill_update_recipient_type_of_personal_messages_to_dm_group'
    ) THEN
        CALL pg_temp.zulip_convert_personal_recipients();
        -- Migration 0794 adds constraints to the same conversation table.
        SET CONSTRAINTS ALL IMMEDIATE;
        SET CONSTRAINTS ALL DEFERRED;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0790_backfill_update_recipient_type_of_personal_messages_to_dm_group', clock_timestamp());
    END IF;

    -- Django introspects the indexed column because the names vary by release.
    FOR old_index IN
        SELECT indexed.relname
        FROM pg_catalog.pg_index AS entry
        JOIN pg_catalog.pg_class AS indexed ON indexed.oid = entry.indexrelid
        JOIN pg_catalog.pg_attribute AS attribute
          ON attribute.attrelid = entry.indrelid AND attribute.attnum = entry.indkey[0]
        WHERE entry.indrelid IN ('zulip.zerver_usermessage'::regclass, 'zulip.zerver_archivedusermessage'::regclass)
          AND entry.indnatts = 1 AND attribute.attname = 'user_profile_id'
          AND NOT EXISTS (SELECT FROM pg_catalog.pg_constraint WHERE conindid = entry.indexrelid)
    LOOP
        EXECUTE format('DROP INDEX zulip.%I', old_index);
    END LOOP;

    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0791_alter_archivedusermessage_user_profile_and_more', clock_timestamp());
END
$upgrade$;
