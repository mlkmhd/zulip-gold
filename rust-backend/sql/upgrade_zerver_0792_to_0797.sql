LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

DO $upgrade$
DECLARE
    change record;
    old_index name;
    pending_hash boolean;
    pending_recipient boolean;
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name IN (
            '0797_userprofile_is_deleted',
            '0798_remove_userprofile_recipient_and_personal_recipients',
            '0800_cleanup_case_mismatched_legacy_apns_tokens',
            '0803_delete_orphan_recipients_and_huddles',
            '0812_delete_inaccessible_user_topics'
        )
    ) THEN
        RETURN;
    END IF;

    pending_hash := NOT EXISTS (
        SELECT FROM zulip.django_migrations
        WHERE app = 'zerver' AND name = '0793_alter_directmessagegroup_huddle_hash_and_more'
    );
    pending_recipient := NOT EXISTS (
        SELECT FROM zulip.django_migrations
        WHERE app = 'zerver' AND name = '0794_alter_directmessagegroup_recipient_and_more'
    );
    IF pending_hash AND NOT EXISTS (
        SELECT FROM zulip.django_migrations
        WHERE app = 'zerver' AND name = '0792_fix_animated_emoji_still_images'
    ) THEN
        RAISE EXCEPTION 'Missing prerequisite zerver migration 0792_fix_animated_emoji_still_images';
    END IF;

    FOR change IN
        SELECT * FROM (VALUES
            ('zerver_huddle', 'huddle_hash', NULL, pending_hash),
            ('zerver_huddle', 'recipient_id', 'zerver_huddle_recipient_id_e3e1fadc_uniq', pending_recipient),
            ('zerver_stream', 'recipient_id', 'zerver_stream_recipient_id_85263e1b_uniq', pending_recipient)
        ) AS targets(table_name, column_name, constraint_name, pending)
        WHERE pending
    LOOP
        IF change.constraint_name IS NOT NULL AND NOT EXISTS (
            SELECT FROM pg_catalog.pg_constraint
            WHERE conrelid = format('zulip.%I', change.table_name)::regclass
              AND conname = change.constraint_name
        ) THEN
            -- A previous Django run may have created the unique index before
            -- it could attach the constraint.
            IF to_regclass(format('zulip.%I', change.constraint_name)) IS NOT NULL THEN
                EXECUTE format('ALTER TABLE zulip.%I ADD CONSTRAINT %I UNIQUE USING INDEX %I',
                    change.table_name, change.constraint_name, change.constraint_name);
            ELSE
                EXECUTE format('ALTER TABLE zulip.%I ADD CONSTRAINT %I UNIQUE (%I)',
                    change.table_name, change.constraint_name, change.column_name);
            END IF;
        END IF;

        -- The historical nonunique index names vary across releases.
        FOR old_index IN
            SELECT indexed.relname
            FROM pg_catalog.pg_index AS entry
            JOIN pg_catalog.pg_class AS indexed ON indexed.oid = entry.indexrelid
            JOIN pg_catalog.pg_attribute AS attribute
              ON attribute.attrelid = entry.indrelid AND attribute.attnum = entry.indkey[0]
            WHERE entry.indrelid = format('zulip.%I', change.table_name)::regclass
              AND entry.indnatts = 1 AND NOT entry.indisunique AND attribute.attname = change.column_name
        LOOP
            EXECUTE format('DROP INDEX zulip.%I', old_index);
        END LOOP;
    END LOOP;

    IF pending_hash THEN
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0793_alter_directmessagegroup_huddle_hash_and_more', clock_timestamp());
    END IF;
    IF pending_recipient THEN
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0794_alter_directmessagegroup_recipient_and_more', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations
        WHERE app = 'zerver' AND name = '0795_rename_old_twitter_profile_fields'
    ) THEN
        UPDATE zulip.zerver_customprofilefield
        SET name = 'X username', field_data = '{"subtype":"x"}', hint = ''
        WHERE name = 'Twitter' AND field_type = 7 AND field_data = '{"subtype":"twitter"}';
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0795_rename_old_twitter_profile_fields', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations
        WHERE app = 'zerver' AND name = '0796_fix_corrupted_named_user_group_creator'
    ) THEN
        UPDATE zulip.zerver_namedusergroup AS named
        SET creator_id = NULL
        FROM zulip.zerver_userprofile AS creator
        WHERE named.creator_id = creator.id AND named.realm_id <> creator.realm_id;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0796_fix_corrupted_named_user_group_creator', clock_timestamp());
    END IF;

    ALTER TABLE zulip.zerver_userprofile ADD COLUMN is_deleted boolean DEFAULT false NOT NULL;
    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0797_userprofile_is_deleted', clock_timestamp());
END
$upgrade$;
