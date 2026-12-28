LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

\set upgrade_system_bot_realm 'zulipinternal'
\getenv upgrade_system_bot_realm ZULIP_SYSTEM_BOT_REALM
SET LOCAL zulip.upgrade_system_bot_realm = :'upgrade_system_bot_realm';
\set upgrade_notification_bot 'notification-bot@zulip.com'
\getenv upgrade_notification_bot ZULIP_NATIVE_LEGACY_NOTIFICATION_BOT
SET LOCAL zulip.upgrade_notification_bot = :'upgrade_notification_bot';

DO $upgrade$
DECLARE
    notification_bot integer;
    edit_time timestamptz := statement_timestamp();
    edit_entry jsonb;
    original_search_path text := current_setting('search_path');
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND substring(name FROM '^[0-9]{4}') BETWEEN '0684' AND '0822'
    ) THEN
        RETURN;
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0679_zerver_message_edit_history_id'
    ) THEN
        RAISE EXCEPTION 'Missing prerequisite zerver migration 0679_zerver_message_edit_history_id';
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0680_rename_general_chat_to_empty_string_topic'
    ) THEN
        IF EXISTS (SELECT FROM zulip.zerver_realm WHERE string_id = current_setting('zulip.upgrade_system_bot_realm')) THEN
            SELECT profile.id INTO STRICT notification_bot
            FROM zulip.zerver_userprofile AS profile JOIN zulip.zerver_realm AS realm ON realm.id = profile.realm_id
            WHERE realm.string_id = current_setting('zulip.upgrade_system_bot_realm')
                AND upper(profile.email) = upper(current_setting('zulip.upgrade_notification_bot'));
            edit_entry := jsonb_build_array(jsonb_build_object('user_id', notification_bot,
                'timestamp', trunc(extract(epoch FROM edit_time))::bigint, 'prev_topic', 'general chat', 'topic', ''));
            PERFORM set_config('search_path', 'pg_catalog, zulip', true);

            WITH moved AS (
                UPDATE zulip.zerver_message AS message SET subject = '', last_edit_time = edit_time,
                    edit_history = (edit_entry || COALESCE(message.edit_history, '[]')::jsonb)::text
                WHERE upper(message.subject) = 'GENERAL CHAT'
                RETURNING message.realm_id, message.recipient_id
            ), preferences AS (
                DELETE FROM zulip.zerver_usertopic AS preference
                USING zulip.zerver_stream AS stream, (SELECT DISTINCT realm_id, recipient_id FROM moved) AS channel
                WHERE preference.stream_id = stream.id AND stream.realm_id = channel.realm_id
                    AND stream.recipient_id = channel.recipient_id AND lower(preference.topic_name) = 'general chat'
                RETURNING preference.user_profile_id, preference.stream_id, preference.recipient_id,
                    preference.last_updated, preference.visibility_policy
            )
            INSERT INTO zulip.zerver_usertopic (user_profile_id, stream_id, recipient_id, topic_name,
                last_updated, visibility_policy)
            SELECT user_profile_id, stream_id, recipient_id, '', last_updated, visibility_policy FROM preferences
            ON CONFLICT (user_profile_id, stream_id, lower(topic_name)) DO UPDATE SET
                last_updated = EXCLUDED.last_updated, visibility_policy = EXCLUDED.visibility_policy;

            UPDATE zulip.zerver_archivedmessage AS message SET subject = '', last_edit_time = edit_time,
                edit_history = (edit_entry || COALESCE(message.edit_history, '[]')::jsonb)::text
            WHERE upper(message.subject) = 'GENERAL CHAT';
            UPDATE zulip.zerver_scheduledmessage SET subject = '' WHERE upper(subject) = 'GENERAL CHAT';
            SET CONSTRAINTS ALL IMMEDIATE;
            SET CONSTRAINTS ALL DEFERRED;
            PERFORM set_config('search_path', original_search_path, true);
        END IF;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0680_rename_general_chat_to_empty_string_topic', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0681_realm_can_manage_billing_group'
    ) THEN
        ALTER TABLE zulip.zerver_realm ADD COLUMN can_manage_billing_group_id bigint,
            ADD CONSTRAINT zerver_realm_can_manage_billing_g_5d2b10c3_fk_zerver_us
                FOREIGN KEY (can_manage_billing_group_id) REFERENCES zulip.zerver_usergroup (id)
                DEFERRABLE INITIALLY DEFERRED;
        CREATE INDEX zerver_realm_can_manage_billing_group_id_5d2b10c3
            ON zulip.zerver_realm (can_manage_billing_group_id);
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0681_realm_can_manage_billing_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0682_set_default_value_for_can_manage_billing_group'
    ) THEN
        WITH owners AS (
            SELECT realm.id AS realm_id, named.usergroup_ptr_id AS owners_group
            FROM zulip.zerver_realm AS realm JOIN zulip.zerver_namedusergroup AS named ON named.realm_id = realm.id
            WHERE realm.can_manage_billing_group_id IS NULL AND named.name = 'role:owners' AND named.is_system_group
        ), billing_admins AS MATERIALIZED (
            SELECT profile.id AS user_id, owners.realm_id FROM owners
            JOIN zulip.zerver_userprofile AS profile ON profile.realm_id = owners.realm_id
            WHERE profile.is_active AND NOT profile.is_bot AND profile.is_billing_admin
        ), groups AS (
            INSERT INTO zulip.zerver_usergroup (realm_id)
            SELECT DISTINCT realm_id FROM billing_admins RETURNING id, realm_id
        ), members AS (
            INSERT INTO zulip.zerver_usergroupmembership (user_group_id, user_profile_id)
            SELECT groups.id, billing_admins.user_id FROM groups JOIN billing_admins USING (realm_id)
        ), subgroups AS (
            INSERT INTO zulip.zerver_groupgroupmembership (supergroup_id, subgroup_id)
            SELECT groups.id, owners.owners_group FROM groups JOIN owners USING (realm_id)
        )
        UPDATE zulip.zerver_realm AS realm SET can_manage_billing_group_id = COALESCE(groups.id, owners.owners_group)
        FROM owners LEFT JOIN groups USING (realm_id) WHERE realm.id = owners.realm_id;

        SET CONSTRAINTS ALL IMMEDIATE;
        SET CONSTRAINTS ALL DEFERRED;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0682_set_default_value_for_can_manage_billing_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0683_alter_realm_can_manage_billing_group'
    ) THEN
        ALTER TABLE zulip.zerver_realm ALTER COLUMN can_manage_billing_group_id SET NOT NULL;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0683_alter_realm_can_manage_billing_group', clock_timestamp());
    END IF;

    ALTER TABLE zulip.zerver_userprofile DROP COLUMN is_billing_admin;
    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0684_remove_userprofile_is_billing_admin', clock_timestamp());
END
$upgrade$;
