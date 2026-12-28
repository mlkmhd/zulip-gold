LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

\set upgrade_system_realm 'zulipinternal'
\set upgrade_nagios_send 'nagios-send-bot@zulip.com'
\set upgrade_nagios_receive 'nagios-receive-bot@zulip.com'
\set upgrade_nagios_staging_send 'nagios-staging-send-bot@zulip.com'
\set upgrade_nagios_staging_receive 'nagios-staging-receive-bot@zulip.com'
\getenv upgrade_system_realm ZULIP_SYSTEM_BOT_REALM
\getenv upgrade_nagios_send ZULIP_NATIVE_LEGACY_NAGIOS_SEND_BOT
\getenv upgrade_nagios_receive ZULIP_NATIVE_LEGACY_NAGIOS_RECEIVE_BOT
\getenv upgrade_nagios_staging_send ZULIP_NATIVE_LEGACY_NAGIOS_STAGING_SEND_BOT
\getenv upgrade_nagios_staging_receive ZULIP_NATIVE_LEGACY_NAGIOS_STAGING_RECEIVE_BOT
SET LOCAL zulip.upgrade_system_realm = :'upgrade_system_realm';
SET LOCAL zulip.upgrade_nagios_send = :'upgrade_nagios_send';
SET LOCAL zulip.upgrade_nagios_receive = :'upgrade_nagios_receive';
SET LOCAL zulip.upgrade_nagios_staging_send = :'upgrade_nagios_staging_send';
SET LOCAL zulip.upgrade_nagios_staging_receive = :'upgrade_nagios_staging_receive';

DO $upgrade$
DECLARE
    bot_realm integer;
    nagios_sender_id integer;
    nagios_recipient_id integer;
    bot_pair record;
    message_ids integer[];
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND (name = '0001_squashed_0569'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0569' AND '0575'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0577' AND '0621'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0623' AND '0638'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0640' AND '0822')
    ) THEN
        RETURN;
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
            AND name = '0558_realmuserdefault_web_animate_image_previews_and_more'
    ) THEN
        RAISE EXCEPTION 'Missing prerequisite zerver migration 0558_realmuserdefault_web_animate_image_previews_and_more';
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
            AND name = '0559_realm_can_create_web_public_channel_group'
    ) THEN
        ALTER TABLE zulip.zerver_realm ADD COLUMN can_create_web_public_channel_group_id bigint,
            ADD CONSTRAINT zerver_realm_can_create_web_publi_725f9aa6_fk_zerver_us
                FOREIGN KEY (can_create_web_public_channel_group_id)
                REFERENCES zulip.zerver_usergroup (id) DEFERRABLE INITIALLY DEFERRED;
        CREATE INDEX zerver_realm_can_create_web_public_channel_group_id_725f9aa6
            ON zulip.zerver_realm (can_create_web_public_channel_group_id);
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0559_realm_can_create_web_public_channel_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
            AND name = '0560_set_can_create_web_public_channel_group'
    ) THEN
        UPDATE zulip.zerver_realm AS realm SET can_create_web_public_channel_group_id = named.usergroup_ptr_id
        FROM zulip.zerver_namedusergroup AS named
        WHERE realm.can_create_web_public_channel_group_id IS NULL AND named.realm_id = realm.id
            AND named.is_system_group AND named.name = CASE realm.create_web_public_stream_policy
                WHEN 2 THEN 'role:administrators' WHEN 4 THEN 'role:moderators'
                WHEN 6 THEN 'role:nobody' WHEN 7 THEN 'role:owners' END;
        SET CONSTRAINTS ALL IMMEDIATE;
        SET CONSTRAINTS ALL DEFERRED;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0560_set_can_create_web_public_channel_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
            AND name = '0561_alter_realm_can_create_web_public_channel_group'
    ) THEN
        ALTER TABLE zulip.zerver_realm ALTER COLUMN can_create_web_public_channel_group_id SET NOT NULL;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0561_alter_realm_can_create_web_public_channel_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
            AND name = '0562_remove_realm_create_web_public_stream_policy'
    ) THEN
        ALTER TABLE zulip.zerver_realm DROP COLUMN create_web_public_stream_policy;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0562_remove_realm_create_web_public_stream_policy', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0563_zulipinternal_can_delete'
    ) THEN
        UPDATE zulip.zerver_realm SET delete_own_message_policy = 1 WHERE string_id = 'zulipinternal';
        SET CONSTRAINTS ALL IMMEDIATE;
        SET CONSTRAINTS ALL DEFERRED;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0563_zulipinternal_can_delete', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0564_purge_nagios_messages'
    ) THEN
        IF EXISTS (SELECT FROM zulip.zerver_message) THEN
            SELECT realm.id INTO STRICT bot_realm FROM zulip.zerver_realm AS realm
            WHERE realm.string_id = current_setting('zulip.upgrade_system_realm');
            FOR bot_pair IN SELECT * FROM (VALUES
                (current_setting('zulip.upgrade_nagios_send'), current_setting('zulip.upgrade_nagios_receive')),
                (current_setting('zulip.upgrade_nagios_staging_send'), current_setting('zulip.upgrade_nagios_staging_receive'))
            ) AS bots(sender_email, recipient_email)
            LOOP
                BEGIN
                    SELECT profile.id INTO STRICT nagios_sender_id FROM zulip.zerver_userprofile AS profile
                    WHERE profile.realm_id = bot_realm AND profile.delivery_email = bot_pair.sender_email;
                    SELECT profile.recipient_id INTO STRICT nagios_recipient_id FROM zulip.zerver_userprofile AS profile
                    WHERE profile.realm_id = bot_realm AND profile.delivery_email = bot_pair.recipient_email;
                EXCEPTION WHEN no_data_found THEN
                    CONTINUE;
                END;
                LOOP
                    SELECT array_agg(id) INTO message_ids FROM (
                        SELECT message.id FROM zulip.zerver_message AS message
                        WHERE message.realm_id = bot_realm AND message.sender_id = nagios_sender_id
                            AND message.recipient_id = nagios_recipient_id ORDER BY message.id LIMIT 10000 FOR UPDATE
                    ) AS pending;
                    EXIT WHEN message_ids IS NULL;
                    DELETE FROM zulip.zerver_usermessage WHERE message_id = ANY(message_ids);
                    DELETE FROM zulip.zerver_attachment_messages WHERE message_id = ANY(message_ids);
                    DELETE FROM zulip.zerver_message WHERE id = ANY(message_ids);
                END LOOP;
            END LOOP;
        END IF;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0564_purge_nagios_messages', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
            AND name = '0565_realm_can_delete_any_message_group'
    ) THEN
        ALTER TABLE zulip.zerver_realm ADD COLUMN can_delete_any_message_group_id bigint,
            ADD CONSTRAINT zerver_realm_can_delete_any_messa_3a19fdec_fk_zerver_us
                FOREIGN KEY (can_delete_any_message_group_id)
                REFERENCES zulip.zerver_usergroup (id) DEFERRABLE INITIALLY DEFERRED;
        CREATE INDEX zerver_realm_can_delete_any_message_group_id_3a19fdec
            ON zulip.zerver_realm (can_delete_any_message_group_id);
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0565_realm_can_delete_any_message_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
            AND name = '0566_set_default_for_can_delete_any_message_group'
    ) THEN
        UPDATE zulip.zerver_realm AS realm SET can_delete_any_message_group_id = named.usergroup_ptr_id
        FROM zulip.zerver_namedusergroup AS named
        WHERE realm.can_delete_any_message_group_id IS NULL AND named.realm_id = realm.id
            AND named.is_system_group AND named.name = 'role:administrators';
        SET CONSTRAINTS ALL IMMEDIATE;
        SET CONSTRAINTS ALL DEFERRED;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0566_set_default_for_can_delete_any_message_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
            AND name = '0567_alter_realm_can_delete_any_message_group'
    ) THEN
        ALTER TABLE zulip.zerver_realm ALTER COLUMN can_delete_any_message_group_id SET NOT NULL;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0567_alter_realm_can_delete_any_message_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
            AND name = '0568_mark_narrow_to_dm_with_welcome_bot_new_user_as_read'
    ) THEN
        INSERT INTO zulip.zerver_onboardingstep (user_id, onboarding_step, timestamp)
        SELECT profile.id, 'narrow_to_dm_with_welcome_bot_new_user', statement_timestamp()
        FROM zulip.zerver_userprofile AS profile
        WHERE NOT profile.is_bot AND NOT profile.is_mirror_dummy AND profile.tutorial_status <> 'W' AND profile.id > 0;
        SET CONSTRAINTS ALL IMMEDIATE;
        SET CONSTRAINTS ALL DEFERRED;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0568_mark_narrow_to_dm_with_welcome_bot_new_user_as_read', clock_timestamp());
    END IF;

    ALTER TABLE zulip.zerver_userprofile DROP COLUMN tutorial_status;
    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0569_remove_userprofile_tutorial_status', clock_timestamp());
END
$upgrade$;
