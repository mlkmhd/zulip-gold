LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

DO $upgrade$
DECLARE
    selected record;
    owned_sequence regclass;
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name <> '0517_resort_edit_history'
        AND (name IN ('0001_squashed_0569', '0501_mark_introduce_zulip_view_modals_as_read')
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0494' AND '0500'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0502' AND '0575'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0577' AND '0621'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0623' AND '0638'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0640' AND '0822')
    ) THEN
        RETURN;
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0490_renumber_options_desktop_icon_count_display'
    ) THEN
        RAISE EXCEPTION 'Missing prerequisite zerver migration 0490_renumber_options_desktop_icon_count_display';
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0491_alter_realmuserdefault_web_home_view_and_more'
    ) THEN
        -- Django changes the model's default view without changing stored preferences.
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0491_alter_realmuserdefault_web_home_view_and_more', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0492_realm_push_notifications_enabled_and_more'
    ) THEN
        ALTER TABLE zulip.zerver_realm
            ADD COLUMN push_notifications_enabled boolean NOT NULL DEFAULT false,
            ADD COLUMN push_notifications_enabled_end_timestamp timestamp with time zone;
        ALTER TABLE zulip.zerver_realm ALTER COLUMN push_notifications_enabled DROP DEFAULT;
        CREATE INDEX zerver_realm_push_notifications_enabled_f806b849
            ON zulip.zerver_realm (push_notifications_enabled);
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0492_realm_push_notifications_enabled_and_more', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0493_rename_userhotspot_to_onboardingstep'
    ) THEN
        ALTER TABLE zulip.zerver_userhotspot RENAME TO zerver_onboardingstep;
        ALTER TABLE zulip.zerver_onboardingstep RENAME COLUMN hotspot TO onboarding_step;
        owned_sequence := pg_get_serial_sequence('zulip.zerver_onboardingstep', 'id')::regclass;
        IF owned_sequence IS NULL THEN
            RAISE EXCEPTION 'Missing onboarding primary key sequence during zerver migration 0493';
        END IF;
        IF owned_sequence IS DISTINCT FROM to_regclass('zulip.zerver_onboardingstep_id_seq') THEN
            EXECUTE format('ALTER SEQUENCE %s RENAME TO zerver_onboardingstep_id_seq', owned_sequence);
        END IF;

        FOR selected IN SELECT fk.conname, CASE fk.contype
            WHEN 'p' THEN 'zerver_onboardingstep_pkey'
            WHEN 'u' THEN 'zerver_onboardingstep_user_id_onboarding_step_82524e0a_uniq'
            WHEN 'f' THEN 'zerver_onboardingstep_user_id_3ced3a3a_fk_zerver_userprofile_id'
            END AS replacement
        FROM pg_catalog.pg_constraint AS fk
        JOIN pg_catalog.pg_attribute AS user_column ON user_column.attrelid = fk.conrelid
            AND user_column.attname = 'user_id'
        JOIN pg_catalog.pg_attribute AS step_column ON step_column.attrelid = fk.conrelid
            AND step_column.attname = 'onboarding_step'
        WHERE fk.conrelid = 'zulip.zerver_onboardingstep'::regclass
            AND (fk.contype = 'p' OR (fk.contype = 'u' AND fk.conkey = ARRAY[user_column.attnum, step_column.attnum])
                OR (fk.contype = 'f' AND fk.conkey = ARRAY[user_column.attnum]
                    AND fk.confrelid = 'zulip.zerver_userprofile'::regclass))
        LOOP
            IF selected.conname <> selected.replacement THEN
                EXECUTE format('ALTER TABLE zulip.zerver_onboardingstep RENAME CONSTRAINT %I TO %I',
                    selected.conname, selected.replacement);
            END IF;
        END LOOP;

        FOR selected IN SELECT idx.indexrelid::regclass AS old_index
        FROM pg_catalog.pg_index AS idx
        JOIN pg_catalog.pg_attribute AS column_info ON column_info.attrelid = idx.indrelid
        WHERE idx.indrelid = 'zulip.zerver_onboardingstep'::regclass
            AND column_info.attname = 'user_id' AND idx.indnkeyatts = 1 AND idx.indnatts = 1
            AND idx.indkey[0] = column_info.attnum AND idx.indpred IS NULL AND NOT idx.indisunique
        ORDER BY idx.indexrelid LIMIT 1
        LOOP
            IF selected.old_index IS DISTINCT FROM to_regclass('zulip.zerver_onboardingstep_user_id_3ced3a3a') THEN
                EXECUTE format('ALTER INDEX %s RENAME TO zerver_onboardingstep_user_id_3ced3a3a', selected.old_index);
            END IF;
        END LOOP;

        CREATE INDEX IF NOT EXISTS zerver_onboardingstep_user_id_3ced3a3a
            ON zulip.zerver_onboardingstep (user_id);

        INSERT INTO zulip.django_content_type (app_label, model)
        VALUES ('zerver', 'onboardingstep') ON CONFLICT DO NOTHING;
        INSERT INTO zulip.auth_permission (name, content_type_id, codename)
        SELECT 'Can ' || action.name || ' onboarding step', kind.id, action.name || '_onboardingstep'
        FROM zulip.django_content_type AS kind CROSS JOIN unnest(ARRAY['add','change','delete','view']) AS action(name)
        WHERE kind.app_label = 'zerver' AND kind.model = 'onboardingstep' ON CONFLICT DO NOTHING;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0493_rename_userhotspot_to_onboardingstep', clock_timestamp());
    END IF;

    ALTER TABLE zulip.zerver_realmuserdefault
        ADD COLUMN automatically_follow_topics_where_mentioned boolean NOT NULL DEFAULT true;
    ALTER TABLE zulip.zerver_userprofile
        ADD COLUMN automatically_follow_topics_where_mentioned boolean NOT NULL DEFAULT true;
    ALTER TABLE zulip.zerver_realmuserdefault ALTER COLUMN automatically_follow_topics_where_mentioned DROP DEFAULT;
    ALTER TABLE zulip.zerver_userprofile ALTER COLUMN automatically_follow_topics_where_mentioned DROP DEFAULT;
    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0494_realmuserdefault_automatically_follow_topics_where_mentioned_and_more', clock_timestamp());
    SET CONSTRAINTS ALL IMMEDIATE;
    SET CONSTRAINTS ALL DEFERRED;
END
$upgrade$;
