LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

DO $upgrade$
DECLARE
    step record;
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND substring(name FROM '^[0-9]{4}') BETWEEN '0728' AND '0822'
    ) THEN
        RETURN;
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0718_fix_topics_for_direct_messages'
    ) THEN
        RAISE EXCEPTION 'Missing prerequisite zerver migration 0718_fix_topics_for_direct_messages';
    END IF;

    FOR step IN SELECT * FROM (VALUES
        (
            'can_move_messages_within_channel_group_id',
            'zerver_stream_can_move_messages_wi_6fe387ea_fk_zerver_us',
            'zerver_stream_can_move_messages_within_c_6fe387ea',
            '0719_stream_can_move_messages_within_channel_group',
            '0720_set_default_value_for_can_move_messages_within_channel_group',
            '0721_alter_stream_can_move_messages_within_channel_group'
        ), (
            'can_move_messages_out_of_channel_group_id',
            'zerver_stream_can_move_messages_ou_3e767869_fk_zerver_us',
            'zerver_stream_can_move_messages_out_of_c_3e767869',
            '0722_stream_can_move_messages_out_of_channel_group',
            '0723_set_default_value_for_can_move_messages_out_of_channel_group',
            '0724_alter_stream_can_move_messages_out_of_channel_group'
        ), (
            'can_resolve_topics_group_id',
            'zerver_stream_can_resolve_topics_g_459ee02d_fk_zerver_us',
            'zerver_stream_can_resolve_topics_group_id_459ee02d',
            '0726_stream_can_resolve_topics_group',
            '0727_set_default_value_for_stream_can_resolve_topics_group',
            '0728_alter_stream_can_resolve_topics_group'
        )
    ) AS steps(column_name, foreign_key, index_name, added, filled, required)
    ORDER BY added LOOP
        IF step.added = '0726_stream_can_resolve_topics_group' AND NOT EXISTS (
            SELECT FROM zulip.django_migrations WHERE app = 'zerver'
            AND name = '0725_realmuserdefault_web_left_sidebar_unreads_count_summary_and_more'
        ) THEN
            ALTER TABLE zulip.zerver_realmuserdefault
                ADD COLUMN web_left_sidebar_unreads_count_summary boolean DEFAULT true NOT NULL;
            ALTER TABLE zulip.zerver_userprofile
                ADD COLUMN web_left_sidebar_unreads_count_summary boolean DEFAULT true NOT NULL;
            INSERT INTO zulip.django_migrations (app, name, applied)
            VALUES ('zerver', '0725_realmuserdefault_web_left_sidebar_unreads_count_summary_and_more', clock_timestamp());
        END IF;

        IF NOT EXISTS (SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = step.added) THEN
            EXECUTE format('ALTER TABLE zulip.zerver_stream ADD COLUMN %I bigint', step.column_name);
            EXECUTE format(
                'ALTER TABLE zulip.zerver_stream ADD CONSTRAINT %I FOREIGN KEY (%I)
                 REFERENCES zulip.zerver_usergroup(id) DEFERRABLE INITIALLY DEFERRED',
                step.foreign_key,
                step.column_name
            );
            EXECUTE format('CREATE INDEX %I ON zulip.zerver_stream (%I)', step.index_name, step.column_name);
            INSERT INTO zulip.django_migrations (app, name, applied)
            VALUES ('zerver', step.added, clock_timestamp());
        END IF;

        IF NOT EXISTS (SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = step.filled) THEN
            EXECUTE format($backfill$
                UPDATE zulip.zerver_stream AS stream SET %1$I = (
                    SELECT named.usergroup_ptr_id FROM zulip.zerver_namedusergroup AS named
                    WHERE named.name = 'role:nobody' AND named.is_system_group AND named.realm_id = stream.realm_id
                ) WHERE stream.%1$I IS NULL
            $backfill$, step.column_name);
            SET CONSTRAINTS ALL IMMEDIATE;
            SET CONSTRAINTS ALL DEFERRED;
            INSERT INTO zulip.django_migrations (app, name, applied)
            VALUES ('zerver', step.filled, clock_timestamp());
        END IF;

        IF NOT EXISTS (SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = step.required) THEN
            EXECUTE format('ALTER TABLE zulip.zerver_stream ALTER COLUMN %I SET NOT NULL', step.column_name);
            INSERT INTO zulip.django_migrations (app, name, applied)
            VALUES ('zerver', step.required, clock_timestamp());
        END IF;
    END LOOP;
END
$upgrade$;
