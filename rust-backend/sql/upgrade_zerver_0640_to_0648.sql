LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

DO $upgrade$
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND substring(name FROM '^[0-9]{4}') BETWEEN '0648' AND '0822'
    ) THEN
        RETURN;
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0640_merge_20241211_1953'
    ) THEN
        RAISE EXCEPTION 'Missing prerequisite zerver migration 0640_merge_20241211_1953';
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0641_web_suggest_update_time_zone'
    ) THEN
        ALTER TABLE zulip.zerver_realmuserdefault ADD COLUMN web_suggest_update_timezone boolean NOT NULL DEFAULT true;
        ALTER TABLE zulip.zerver_userprofile ADD COLUMN web_suggest_update_timezone boolean NOT NULL DEFAULT true;
        ALTER TABLE zulip.zerver_realmuserdefault ALTER COLUMN web_suggest_update_timezone DROP DEFAULT;
        ALTER TABLE zulip.zerver_userprofile ALTER COLUMN web_suggest_update_timezone DROP DEFAULT;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0641_web_suggest_update_time_zone', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0642_realm_moderation_request_channel'
    ) THEN
        ALTER TABLE zulip.zerver_realm ADD COLUMN moderation_request_channel_id bigint,
            ADD CONSTRAINT zerver_realm_moderation_request_c_1fd26794_fk_zerver_st
                FOREIGN KEY (moderation_request_channel_id) REFERENCES zulip.zerver_stream (id)
                DEFERRABLE INITIALLY DEFERRED;
        CREATE INDEX zerver_realm_moderation_request_channel_id_1fd26794
            ON zulip.zerver_realm (moderation_request_channel_id);
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0642_realm_moderation_request_channel', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0643_realm_scheduled_deletion_date'
    ) THEN
        ALTER TABLE zulip.zerver_realm ADD COLUMN scheduled_deletion_date timestamp with time zone;
        CREATE INDEX zerver_realm_scheduled_deletion_date_5a66dac5 ON zulip.zerver_realm (scheduled_deletion_date);
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0643_realm_scheduled_deletion_date', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0644_check_update_all_channels_active_status'
    ) THEN
        UPDATE zulip.zerver_stream AS channel SET is_recently_active = false
        FROM zulip.zerver_realm AS realm
        WHERE channel.realm_id = realm.id AND NOT realm.deactivated AND channel.is_recently_active
            AND NOT EXISTS (
                SELECT FROM zulip.zerver_message AS message
                JOIN zulip.zerver_recipient AS recipient ON recipient.id = message.recipient_id
                WHERE message.realm_id = realm.id AND recipient.type = 2 AND recipient.type_id = channel.id
                    AND message.date_sent >= statement_timestamp() - interval '4320 hours'
            );
        SET CONSTRAINTS ALL IMMEDIATE;
        SET CONSTRAINTS ALL DEFERRED;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0644_check_update_all_channels_active_status', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0645_stream_can_send_message_group'
    ) THEN
        ALTER TABLE zulip.zerver_stream ADD COLUMN can_send_message_group_id bigint,
            ADD CONSTRAINT zerver_stream_can_send_message_gro_52ab4abe_fk_zerver_us
                FOREIGN KEY (can_send_message_group_id) REFERENCES zulip.zerver_usergroup (id)
                DEFERRABLE INITIALLY DEFERRED;
        CREATE INDEX zerver_stream_can_send_message_group_id_52ab4abe
            ON zulip.zerver_stream (can_send_message_group_id);
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0645_stream_can_send_message_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0646_set_default_for_can_send_message_group'
    ) THEN
        UPDATE zulip.zerver_stream AS channel SET can_send_message_group_id = named.usergroup_ptr_id
        FROM zulip.zerver_namedusergroup AS named
        JOIN (VALUES (1, 'role:everyone'), (2, 'role:administrators'),
                     (3, 'role:fullmembers'), (4, 'role:moderators')) AS policies(value, name) USING (name)
        WHERE channel.can_send_message_group_id IS NULL AND named.realm_id = channel.realm_id
            AND named.is_system_group AND channel.stream_post_policy = policies.value;
        SET CONSTRAINTS ALL IMMEDIATE;
        SET CONSTRAINTS ALL DEFERRED;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0646_set_default_for_can_send_message_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0647_alter_stream_can_send_message_group'
    ) THEN
        ALTER TABLE zulip.zerver_stream ALTER COLUMN can_send_message_group_id SET NOT NULL;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0647_alter_stream_can_send_message_group', clock_timestamp());
    END IF;

    ALTER TABLE zulip.zerver_stream DROP COLUMN stream_post_policy;
    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0648_remove_stream_stream_post_policy', clock_timestamp());
END
$upgrade$;
