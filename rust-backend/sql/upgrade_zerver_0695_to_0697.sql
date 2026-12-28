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
        AND substring(name FROM '^[0-9]{4}') BETWEEN '0697' AND '0822'
    ) THEN
        RETURN;
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0695_is_channel_message_stats'
    ) THEN
        RAISE EXCEPTION 'Missing prerequisite zerver migration 0695_is_channel_message_stats';
    END IF;

    -- These message updates fire the existing full-text search trigger.
    PERFORM set_config('search_path', 'pg_catalog, zulip', true);

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0696_rename_no_topic_to_empty_string_topic'
    ) THEN
        IF EXISTS (SELECT FROM zulip.zerver_realm WHERE string_id = current_setting('zulip.upgrade_system_bot_realm')) THEN
            SELECT profile.id INTO STRICT notification_bot
            FROM zulip.zerver_userprofile AS profile JOIN zulip.zerver_realm AS realm ON realm.id = profile.realm_id
            WHERE realm.string_id = current_setting('zulip.upgrade_system_bot_realm')
                AND upper(profile.email) = upper(current_setting('zulip.upgrade_notification_bot'));
            edit_entry := jsonb_build_array(jsonb_build_object('user_id', notification_bot,
                'timestamp', trunc(extract(epoch FROM edit_time))::bigint, 'prev_topic', '(no topic)', 'topic', ''));

            -- Preserve channels that already had a distinct empty topic.
            CREATE TEMP TABLE zulip_existing_empty_topics ON COMMIT DROP AS
            SELECT DISTINCT realm_id, recipient_id FROM zulip.zerver_message
            WHERE is_channel_message AND subject = '';
            CREATE UNIQUE INDEX ON pg_temp.zulip_existing_empty_topics (realm_id, recipient_id);

            WITH moved AS (
                UPDATE zulip.zerver_message AS message SET subject = '', last_edit_time = edit_time,
                    edit_history = (edit_entry || COALESCE(message.edit_history, '[]')::jsonb)::text
                WHERE message.is_channel_message AND upper(message.subject) = '(NO TOPIC)'
                    AND NOT EXISTS (SELECT FROM pg_temp.zulip_existing_empty_topics AS empty
                        WHERE empty.realm_id = message.realm_id AND empty.recipient_id = message.recipient_id)
                RETURNING message.realm_id, message.recipient_id
            ), preferences AS (
                DELETE FROM zulip.zerver_usertopic AS preference
                USING zulip.zerver_stream AS stream, (SELECT DISTINCT realm_id, recipient_id FROM moved) AS channel
                WHERE preference.stream_id = stream.id AND stream.realm_id = channel.realm_id
                    AND stream.recipient_id = channel.recipient_id AND lower(preference.topic_name) = '(no topic)'
                RETURNING preference.user_profile_id, preference.stream_id, preference.recipient_id,
                    preference.last_updated, preference.visibility_policy
            )
            INSERT INTO zulip.zerver_usertopic (user_profile_id, stream_id, recipient_id, topic_name,
                last_updated, visibility_policy)
            SELECT user_profile_id, stream_id, recipient_id, '', last_updated, visibility_policy FROM preferences
            ON CONFLICT (user_profile_id, stream_id, lower(topic_name)) DO UPDATE SET
                last_updated = EXCLUDED.last_updated, visibility_policy = EXCLUDED.visibility_policy;

            INSERT INTO pg_temp.zulip_existing_empty_topics
            SELECT DISTINCT realm_id, recipient_id FROM zulip.zerver_archivedmessage
            WHERE is_channel_message AND subject = '' ON CONFLICT DO NOTHING;

            UPDATE zulip.zerver_archivedmessage AS message SET subject = '', last_edit_time = edit_time,
                edit_history = (edit_entry || COALESCE(message.edit_history, '[]')::jsonb)::text
            WHERE message.is_channel_message AND upper(message.subject) = '(NO TOPIC)'
                AND NOT EXISTS (SELECT FROM pg_temp.zulip_existing_empty_topics AS empty
                    WHERE empty.realm_id = message.realm_id AND empty.recipient_id = message.recipient_id);

            UPDATE zulip.zerver_scheduledmessage SET subject = '' WHERE upper(subject) = '(NO TOPIC)';
            -- Later migrations alter the message and preference tables.
            SET CONSTRAINTS ALL IMMEDIATE;
            SET CONSTRAINTS ALL DEFERRED;
        END IF;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0696_rename_no_topic_to_empty_string_topic', clock_timestamp());
    END IF;

    UPDATE zulip.zerver_message AS message SET subject = ''
    FROM zulip.zerver_recipient AS recipient, zulip.zerver_client AS client
    WHERE message.recipient_id = recipient.id AND recipient.type IN (1, 3)
        AND message.sending_client_id = client.id AND client.name = 'populate_db' AND message.subject <> '';
    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0697_empty_topic_name_for_dms_from_third_party_imports', clock_timestamp());

    PERFORM set_config('search_path', original_search_path, true);
END
$upgrade$;
