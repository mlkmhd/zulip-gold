-- Apply only to a disposable database at 0803 before testing data upgrades.
BEGIN;
SET LOCAL search_path = pg_catalog, zulip;
DO $seed$
DECLARE
    owner zerver_userprofile;
    bot_id integer;
    client_id integer;
    fixture_recipient integer;
    orphan_stream integer;
    orphan_bot_group integer;
    live_group integer;
    huddle_id bigint;
    hash text;
    message_id integer;
    transaction_id bigint;
    attachment_id bigint;
    scheduled_id bigint;
BEGIN
    SELECT * INTO STRICT owner FROM zerver_userprofile
    WHERE role = 100 AND is_active AND NOT is_bot ORDER BY id LIMIT 1;
    SELECT id INTO bot_id FROM zerver_userprofile WHERE delivery_email = 'welcome-bot@zulip.com' LIMIT 1;
    IF bot_id IS NULL THEN
        INSERT INTO zerver_userprofile
        SELECT * FROM jsonb_populate_record(NULL::zerver_userprofile, to_jsonb(owner) ||
            jsonb_build_object('id', nextval('zerver_userprofile_id_seq'), 'uuid', gen_random_uuid(),
                'email', 'welcome-bot@zulip.com', 'delivery_email', 'welcome-bot@zulip.com',
                'api_key', repeat('w', 32), 'full_name', 'Upgrade fixture bot', 'is_bot', true))
        RETURNING id INTO bot_id;
    END IF;

    INSERT INTO zerver_realmexport (realm_id, acting_user_id, type, status, date_requested, export_path, stats)
    VALUES (owner.realm_id, owner.id, 1, 3, now(), NULL, '{"fixture":"imported"}'),
           (owner.realm_id, owner.id, 1, 3, now(), 'export.tar.gz', '{"fixture":"available"}'),
           (owner.realm_id, NULL, 1, 3, now(), NULL, '{"fixture":"command line"}'),
           (owner.realm_id, NULL, 1, 6, now(), NULL, '{"fixture":"legacy command line"}');

    INSERT INTO zerver_recipient (type, type_id) VALUES (2, -800) RETURNING id INTO orphan_stream;
    FOREACH hash IN ARRAY ARRAY['fixture bot group', 'fixture empty group', 'fixture live group'] LOOP
        INSERT INTO zerver_huddle (huddle_hash, group_size) VALUES (hash, 1) RETURNING id INTO huddle_id;
        INSERT INTO zerver_recipient (type, type_id) VALUES (3, huddle_id) RETURNING id INTO fixture_recipient;
        UPDATE zerver_huddle SET recipient_id = fixture_recipient WHERE id = huddle_id;
        IF hash = 'fixture bot group' THEN
            orphan_bot_group := fixture_recipient;
        ELSIF hash = 'fixture live group' THEN
            live_group := fixture_recipient;
        END IF;
    END LOOP;
    INSERT INTO zerver_subscription (recipient_id, user_profile_id, active, is_user_active, is_muted, color, pin_to_top)
    VALUES (orphan_bot_group, bot_id, true, true, false, '#76ce90', false),
           (live_group, owner.id, false, true, false, '#76ce90', false);

    INSERT INTO zerver_client (name) VALUES ('upgrade-0800-fixture') RETURNING id INTO client_id;
    FOREACH fixture_recipient IN ARRAY ARRAY[orphan_stream, orphan_bot_group, live_group] LOOP
        INSERT INTO zerver_message (realm_id, sender_id, recipient_id, sending_client_id, subject, content,
            rendered_content, rendered_content_version, date_sent, has_attachment, has_image, has_link, is_channel_message)
        VALUES (owner.realm_id, owner.id, fixture_recipient, client_id, 'Upgrade 0800 fixture',
            CASE WHEN fixture_recipient = live_group THEN 'retain live message' ELSE 'remove orphan message' END,
            '<p>Fixture</p>', 1, now(), false, false, false, fixture_recipient = orphan_stream)
        RETURNING id INTO message_id;
        INSERT INTO zerver_usermessage (message_id, user_profile_id, flags) VALUES (message_id, owner.id, 1);
        IF fixture_recipient = orphan_bot_group THEN
            INSERT INTO zerver_scheduledmessage (subject, content, rendered_content, scheduled_timestamp,
                read_by_sender, delivered, has_attachment, failed, delivery_type, delivered_message_id,
                realm_id, recipient_id, sender_id, sending_client_id, request_timestamp)
            VALUES ('remove delivered scheduled fixture', 'fixture', '<p>Fixture</p>', now(),
                true, true, true, false, 1, message_id, owner.realm_id, live_group, owner.id, client_id, now())
            RETURNING id INTO scheduled_id;
            INSERT INTO zerver_attachment (file_name, path_id, create_time, size, owner_id, realm_id)
            VALUES ('schedule.txt', 'fixture/0800/schedule.txt', now(), 0, owner.id, owner.realm_id)
            RETURNING id INTO attachment_id;
            INSERT INTO zerver_attachment_scheduled_messages (attachment_id, scheduledmessage_id)
            VALUES (attachment_id, scheduled_id);
        END IF;
    END LOOP;

    INSERT INTO zerver_archivetransaction (timestamp, restored, type, realm_id, protect_from_deletion)
    VALUES (now(), false, 1, owner.realm_id, false) RETURNING id INTO transaction_id;
    INSERT INTO zerver_archivedmessage (realm_id, sender_id, recipient_id, sending_client_id, subject,
        content, date_sent, has_attachment, has_image, has_link, is_channel_message, archive_transaction_id)
    VALUES (owner.realm_id, owner.id, orphan_stream, client_id, 'Upgrade 0800 fixture',
        'remove archived fixture', now(), false, false, false, true, transaction_id)
    RETURNING id INTO message_id;
    INSERT INTO zerver_archivedusermessage (message_id, user_profile_id, flags) VALUES (message_id, owner.id, 1);
    INSERT INTO zerver_draft (recipient_id, user_profile_id, topic, content, last_edit_time)
    VALUES (orphan_bot_group, owner.id, 'Upgrade 0800 fixture', 'retain draft without recipient', now());
END
$seed$;

DELETE FROM django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0801' AND '0803';
COMMIT;
