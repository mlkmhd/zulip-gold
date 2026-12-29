LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

DO $upgrade$
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name <> '0517_resort_edit_history'
        AND (name IN ('0001_squashed_0569', '0501_mark_introduce_zulip_view_modals_as_read')
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0475' AND '0500'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0502' AND '0575'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0577' AND '0621'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0623' AND '0638'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0640' AND '0822')
    ) THEN
        RETURN;
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0471_alter_realm_create_multiuse_invite_group'
    ) THEN
        RAISE EXCEPTION 'Missing prerequisite zerver migration 0471_alter_realm_create_multiuse_invite_group';
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0472_add_message_realm_id_indexes'
    ) THEN
        CREATE INDEX IF NOT EXISTS zerver_message_realm_recipient_id
            ON zulip.zerver_message (realm_id, recipient_id, id);
        CREATE INDEX IF NOT EXISTS zerver_message_realm_recipient_date_sent
            ON zulip.zerver_message (realm_id, recipient_id, date_sent);
        CREATE INDEX IF NOT EXISTS zerver_message_realm_sender_recipient
            ON zulip.zerver_message (realm_id, sender_id, recipient_id);
        CREATE INDEX IF NOT EXISTS zerver_message_realm_date_sent ON zulip.zerver_message (realm_id, date_sent);
        CREATE INDEX IF NOT EXISTS zerver_message_realm_upper_subject
            ON zulip.zerver_message (realm_id, upper(subject), id DESC NULLS LAST);
        CREATE INDEX IF NOT EXISTS zerver_message_realm_recipient_upper_subject
            ON zulip.zerver_message (realm_id, recipient_id, upper(subject), id DESC NULLS LAST);
        CREATE INDEX IF NOT EXISTS zerver_message_realm_recipient_subject
            ON zulip.zerver_message (realm_id, recipient_id, subject, id DESC NULLS LAST);
        CREATE INDEX IF NOT EXISTS zerver_message_realm_id ON zulip.zerver_message (realm_id, id DESC NULLS LAST);
        CREATE INDEX IF NOT EXISTS zerver_realm_unsent_scheduled_messages_by_user
            ON zulip.zerver_scheduledmessage (realm_id, sender_id, delivery_type, scheduled_timestamp)
            WHERE NOT delivered;
        CREATE STATISTICS IF NOT EXISTS zulip.zerver_message_realm_recipient
            ON realm_id, recipient_id FROM zulip.zerver_message;
        CREATE STATISTICS IF NOT EXISTS zulip.zerver_message_realm_sender
            ON realm_id, sender_id FROM zulip.zerver_message;
        ANALYZE zulip.zerver_message;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0472_add_message_realm_id_indexes', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0473_remove_message_non_realm_id_indexes'
    ) THEN
        DROP INDEX IF EXISTS zulip.upper_subject_idx, zulip.zerver_message_recipient_upper_subject,
            zulip.zerver_message_recipient_subject, zulip.zerver_unsent_scheduled_messages_by_user;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0473_remove_message_non_realm_id_indexes', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0474_realmuserdefault_web_stream_unreads_count_display_policy_and_more'
    ) THEN
        ALTER TABLE zulip.zerver_realmuserdefault ADD COLUMN web_stream_unreads_count_display_policy smallint
            NOT NULL DEFAULT 2 CHECK (web_stream_unreads_count_display_policy >= 0);
        ALTER TABLE zulip.zerver_userprofile ADD COLUMN web_stream_unreads_count_display_policy smallint
            NOT NULL DEFAULT 2 CHECK (web_stream_unreads_count_display_policy >= 0);
        ALTER TABLE zulip.zerver_realmuserdefault ALTER COLUMN web_stream_unreads_count_display_policy DROP DEFAULT;
        ALTER TABLE zulip.zerver_userprofile ALTER COLUMN web_stream_unreads_count_display_policy DROP DEFAULT;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0474_realmuserdefault_web_stream_unreads_count_display_policy_and_more', clock_timestamp());
    END IF;

    ALTER TABLE zulip.zerver_realm ADD COLUMN jitsi_server_url varchar(200);
    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0475_realm_jitsi_server_url', clock_timestamp());
END
$upgrade$;
