LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

\set upgrade_email_gateway_bot 'emailgateway@zulip.com'
\set upgrade_notification_bot 'notification-bot@zulip.com'
\set upgrade_welcome_bot 'welcome-bot@zulip.com'
\getenv upgrade_email_gateway_bot ZULIP_NATIVE_LEGACY_EMAIL_GATEWAY_BOT
\getenv upgrade_notification_bot ZULIP_NATIVE_LEGACY_NOTIFICATION_BOT
\getenv upgrade_welcome_bot ZULIP_NATIVE_LEGACY_WELCOME_BOT
SET LOCAL zulip.upgrade_email_gateway_bot = :'upgrade_email_gateway_bot';
SET LOCAL zulip.upgrade_notification_bot = :'upgrade_notification_bot';
SET LOCAL zulip.upgrade_welcome_bot = :'upgrade_welcome_bot';

DO $upgrade$
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND (name = '0616_userprofile_can_change_user_emails'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0617' AND '0621'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0623' AND '0638'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0640' AND '0822')
    ) THEN
        RETURN;
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0610_mark_introduce_resolve_topic_modal_as_read'
    ) THEN
        RAISE EXCEPTION 'Missing prerequisite zerver migration 0610_mark_introduce_resolve_topic_modal_as_read';
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0611_realm_can_move_messages_between_channels_group'
    ) THEN
        ALTER TABLE zulip.zerver_realm ADD COLUMN can_move_messages_between_channels_group_id bigint,
            ADD CONSTRAINT zerver_realm_can_move_messages_be_35537010_fk_zerver_us
                FOREIGN KEY (can_move_messages_between_channels_group_id) REFERENCES zulip.zerver_usergroup (id)
                DEFERRABLE INITIALLY DEFERRED;
        CREATE INDEX zerver_realm_can_move_messages_between__35537010
            ON zulip.zerver_realm (can_move_messages_between_channels_group_id);
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0611_realm_can_move_messages_between_channels_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0612_set_default_value_for_can_move_messages_between_channels_group'
    ) THEN
        UPDATE zulip.zerver_realm AS realm SET can_move_messages_between_channels_group_id = named.usergroup_ptr_id
        FROM zulip.zerver_namedusergroup AS named
        JOIN (VALUES (1, 'role:members'), (2, 'role:administrators'), (3, 'role:fullmembers'),
                     (4, 'role:moderators'), (6, 'role:nobody')) AS policies(value, name) USING (name)
        WHERE realm.can_move_messages_between_channels_group_id IS NULL AND named.realm_id = realm.id
            AND named.is_system_group AND realm.move_messages_between_streams_policy = policies.value;
        SET CONSTRAINTS ALL IMMEDIATE;
        SET CONSTRAINTS ALL DEFERRED;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0612_set_default_value_for_can_move_messages_between_channels_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0613_alter_realm_can_move_messages_between_channels_group'
    ) THEN
        ALTER TABLE zulip.zerver_realm ALTER COLUMN can_move_messages_between_channels_group_id SET NOT NULL;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0613_alter_realm_can_move_messages_between_channels_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0614_remove_realm_move_messages_between_streams_policy'
    ) THEN
        ALTER TABLE zulip.zerver_realm DROP COLUMN move_messages_between_streams_policy;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0614_remove_realm_move_messages_between_streams_policy', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0615_system_bot_avatars'
    ) THEN
        UPDATE zulip.zerver_userprofile SET avatar_source = 'U' WHERE email IN (
            current_setting('zulip.upgrade_email_gateway_bot'), current_setting('zulip.upgrade_notification_bot'),
            current_setting('zulip.upgrade_welcome_bot')
        );
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0615_system_bot_avatars', clock_timestamp());
    END IF;

    -- The avatar update can leave deferred profile triggers in a combined upgrade.
    SET CONSTRAINTS ALL IMMEDIATE;
    SET CONSTRAINTS ALL DEFERRED;
    ALTER TABLE zulip.zerver_userprofile ADD COLUMN can_change_user_emails boolean NOT NULL DEFAULT false;
    ALTER TABLE zulip.zerver_userprofile ALTER COLUMN can_change_user_emails DROP DEFAULT;
    CREATE INDEX zerver_userprofile_can_change_user_emails_f1463466 ON zulip.zerver_userprofile (can_change_user_emails);
    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0616_userprofile_can_change_user_emails', clock_timestamp());
END
$upgrade$;
