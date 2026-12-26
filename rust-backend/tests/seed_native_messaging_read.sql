-- Use only in a freshly initialized, disposable Compose fixture.
BEGIN;
SET LOCAL search_path = pg_catalog, zulip;
DO $seed$
DECLARE
    organization integer;
    owner integer;
    general zulip.zerver_stream;
    nobody bigint;
    private_channel bigint;
    private_recipient integer;
    visible_message integer;
    private_message integer;
    client integer;
BEGIN
    SELECT id INTO STRICT organization FROM zulip.zerver_realm WHERE string_id = '';
    SELECT id INTO STRICT owner FROM zulip.zerver_userprofile
    WHERE realm_id = organization AND role = 100 AND is_active AND NOT is_bot;
    IF EXISTS (SELECT FROM zulip.zerver_message WHERE realm_id = organization) THEN
        RAISE EXCEPTION 'This fixture requires a disposable organization with no messages';
    END IF;
    SELECT * INTO STRICT general FROM zulip.zerver_stream
    WHERE realm_id = organization AND name = 'general' AND NOT invite_only;
    SELECT usergroup_ptr_id INTO STRICT nobody FROM zulip.zerver_namedusergroup
    WHERE realm_id = organization AND is_system_group AND name = 'role:nobody';
    INSERT INTO zulip.zerver_client (name) VALUES ('website') ON CONFLICT (name) DO NOTHING;
    SELECT id INTO STRICT client FROM zulip.zerver_client WHERE name = 'website';

    -- This owner has no generated avatar in the native first-install fixture.
    UPDATE zulip.zerver_userprofile SET avatar_source = 'G' WHERE id = owner;
    private_channel := nextval('zulip.zerver_stream_id_seq');
    INSERT INTO zulip.zerver_recipient (type_id, type)
    VALUES (private_channel, 2) RETURNING id INTO private_recipient;
    INSERT INTO zulip.zerver_stream SELECT * FROM jsonb_populate_record(
        NULL::zulip.zerver_stream, to_jsonb(general) || jsonb_build_object(
            'id', private_channel, 'name', 'native private fixture', 'recipient_id', private_recipient,
            'invite_only', true, 'is_web_public', false, 'history_public_to_subscribers', false,
            'can_subscribe_group_id', nobody, 'can_add_subscribers_group_id', nobody,
            'first_message_id', NULL, 'subscriber_count', 0
        )
    );

    INSERT INTO zulip.zerver_message
        (realm_id, sender_id, recipient_id, sending_client_id, subject, content, rendered_content,
         rendered_content_version, date_sent, has_attachment, has_image, has_link, is_channel_message)
    VALUES
        (organization, owner, general.recipient_id, client, 'Native read topic', 'Native visible message',
         '<p>Native visible message</p>', 1, now(), false, false, false, true)
    RETURNING id INTO visible_message;
    INSERT INTO zulip.zerver_message
        (realm_id, sender_id, recipient_id, sending_client_id, subject, content, rendered_content,
         rendered_content_version, date_sent, has_attachment, has_image, has_link, is_channel_message)
    VALUES
        (organization, owner, private_recipient, client, 'Native private topic', 'Native private message',
         '<p>Native private message</p>', 1, now(), false, false, false, true)
    RETURNING id INTO private_message;

    -- Simulate a receipt retained after a user loses private channel access.
    INSERT INTO zulip.zerver_usermessage (user_profile_id, message_id, flags)
    VALUES (owner, visible_message, 1), (owner, private_message, 1);
    UPDATE zulip.zerver_stream SET first_message_id = visible_message WHERE id = general.id;
    UPDATE zulip.zerver_stream SET first_message_id = private_message WHERE id = private_channel;
END
$seed$;
COMMIT;

SELECT json_build_object(
    'channel', (SELECT id FROM zulip.zerver_stream WHERE realm_id = root.id AND name = 'general'),
    'private_channel', (SELECT id FROM zulip.zerver_stream WHERE realm_id = root.id AND name = 'native private fixture'),
    'visible_message', (SELECT id FROM zulip.zerver_message WHERE realm_id = root.id AND subject = 'Native read topic'),
    'private_message', (SELECT id FROM zulip.zerver_message WHERE realm_id = root.id AND subject = 'Native private topic')
)
FROM zulip.zerver_realm AS root WHERE root.string_id = '';
