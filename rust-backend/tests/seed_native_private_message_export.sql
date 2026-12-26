-- Extend the disposable messaging fixture with consent and protected history.
\if :{?system_realm}
\else
\set system_realm zulipinternal
\endif
BEGIN;
SET LOCAL search_path = pg_catalog, zulip;
SELECT set_config('zulip.test_system_realm', :'system_realm', true);
DO $seed$
DECLARE
    root_realm integer;
    internal_realm integer;
    owner zerver_userprofile;
    peer_id integer := nextval('zerver_userprofile_id_seq');
    deactivated_id integer := nextval('zerver_userprofile_id_seq');
    outsider_id integer := nextval('zerver_userprofile_id_seq');
    system_bot_id integer;
    private_message zerver_message;
    base_subscription zerver_subscription;
    group_id bigint;
    group_recipient integer;
    second_participant integer;
    first_participant integer;
    sample_id integer;
    label text;
BEGIN
    SELECT id INTO STRICT root_realm FROM zerver_realm WHERE string_id = '';
    SELECT id INTO STRICT internal_realm FROM zerver_realm WHERE string_id = current_setting('zulip.test_system_realm');
    SELECT * INTO STRICT owner FROM zerver_userprofile WHERE realm_id = root_realm AND role = 100;
    SELECT id INTO STRICT system_bot_id FROM zerver_userprofile
    WHERE realm_id = internal_realm AND is_bot AND email = 'notification-bot@zulip.com';
    SELECT * INTO STRICT private_message FROM zerver_message
    WHERE realm_id = root_realm AND content = 'Native private message';
    SELECT * INTO STRICT base_subscription FROM zerver_subscription
    WHERE user_profile_id = owner.id AND recipient_id = (
        SELECT recipient_id FROM zerver_stream WHERE realm_id = root_realm AND name = 'general'
    );
    UPDATE zerver_realmuserdefault SET emojiset = 'google' WHERE realm_id = root_realm;
    UPDATE zerver_userprofile SET allow_private_data_export = true, emojiset = 'twitter' WHERE id = owner.id;
    INSERT INTO zerver_userprofile
    SELECT * FROM jsonb_populate_record(NULL::zerver_userprofile, to_jsonb(owner) || jsonb_build_object(
        'id', peer_id, 'email', 'peer-consent-fixture@example.test', 'delivery_email', 'peer-consent-fixture@example.test',
        'uuid', gen_random_uuid(), 'api_key', replace(gen_random_uuid()::text, '-', ''),
        'role', 400, 'allow_private_data_export', false, 'email_address_visibility', 4, 'emojiset', 'twitter'
    ));
    INSERT INTO zerver_userprofile
    SELECT * FROM jsonb_populate_record(NULL::zerver_userprofile, to_jsonb(owner) || jsonb_build_object(
        'id', deactivated_id, 'email', 'inactive-consent-fixture@example.test', 'delivery_email', 'inactive-consent-fixture@example.test',
        'uuid', gen_random_uuid(), 'api_key', replace(gen_random_uuid()::text, '-', ''),
        'role', 400, 'allow_private_data_export', false, 'is_active', false, 'is_mirror_dummy', false,
        'email_address_visibility', 1
    ));
    INSERT INTO zerver_userprofile
    SELECT * FROM jsonb_populate_record(NULL::zerver_userprofile, to_jsonb(owner) || jsonb_build_object(
        'id', outsider_id, 'email', 'outside-consent-fixture@example.test', 'delivery_email', 'outside-consent-fixture@example.test',
        'realm_id', internal_realm, 'uuid', gen_random_uuid(), 'api_key', replace(gen_random_uuid()::text, '-', ''),
        'role', 400, 'allow_private_data_export', false
    ));

    INSERT INTO zerver_subscription
    SELECT * FROM jsonb_populate_record(NULL::zerver_subscription, to_jsonb(base_subscription) || jsonb_build_object(
        'id', nextval('zerver_subscription_id_seq'), 'recipient_id', private_message.recipient_id, 'active', true
    ));
    UPDATE zerver_subscription SET is_muted = true, desktop_notifications = false WHERE id = base_subscription.id;
    INSERT INTO zerver_subscription
    SELECT * FROM jsonb_populate_record(NULL::zerver_subscription, to_jsonb(base_subscription) || jsonb_build_object(
        'id', nextval('zerver_subscription_id_seq'), 'user_profile_id', peer_id,
        'is_muted', true, 'desktop_notifications', false
    ));
    INSERT INTO zerver_message
    SELECT * FROM jsonb_populate_record(NULL::zerver_message, to_jsonb(private_message) || jsonb_build_object(
        'id', nextval('zerver_message_id_seq'), 'content', 'Protected message without receipt',
        'rendered_content', '<p>Protected message without receipt</p>'
    ));

    FOR first_participant, second_participant, label IN
        SELECT * FROM (VALUES
            (peer_id, owner.id, 'Consenting direct conversation'),
            (peer_id, system_bot_id, 'Unconsented direct conversation'),
            (owner.id, outsider_id, 'Foreign direct conversation')
        ) AS fixtures(first_id, second_id, label)
    LOOP
        INSERT INTO zerver_huddle (huddle_hash, group_size)
        VALUES (md5(label), 2) RETURNING id INTO group_id;
        INSERT INTO zerver_recipient (type_id, type)
        VALUES (group_id, 3) RETURNING id INTO group_recipient;
        UPDATE zerver_huddle SET recipient_id = group_recipient WHERE id = group_id;
        INSERT INTO zerver_subscription
        SELECT * FROM jsonb_populate_record(NULL::zerver_subscription, to_jsonb(base_subscription) || jsonb_build_object(
            'id', nextval('zerver_subscription_id_seq'), 'recipient_id', group_recipient,
            'user_profile_id', first_participant, 'active', true
        ));
        INSERT INTO zerver_subscription
        SELECT * FROM jsonb_populate_record(NULL::zerver_subscription, to_jsonb(base_subscription) || jsonb_build_object(
            'id', nextval('zerver_subscription_id_seq'), 'recipient_id', group_recipient,
            'user_profile_id', second_participant, 'active', true
        ));
        INSERT INTO zerver_message
        SELECT * FROM jsonb_populate_record(NULL::zerver_message, to_jsonb(private_message) || jsonb_build_object(
            'id', nextval('zerver_message_id_seq'), 'recipient_id', group_recipient,
            'sender_id', first_participant, 'subject', '', 'content', label,
            'rendered_content', '<p>' || label || '</p>', 'is_channel_message', false
        ))
        RETURNING id INTO sample_id;
        INSERT INTO zerver_usermessage (user_profile_id, message_id, flags)
        VALUES (first_participant, sample_id, 1), (second_participant, sample_id, 1);
    END LOOP;

    WITH sample AS (
        SELECT message.id, message.realm_id, message.sender_id, fixture.filename
        FROM zerver_message AS message
        JOIN (VALUES ('Native visible message', 'public.txt'),
            ('Native private message', 'consented.txt'),
            ('Protected message without receipt', 'hidden.txt'),
            ('Foreign direct conversation', 'foreign.txt')) AS fixture(content, filename)
            ON fixture.content = message.content
        WHERE message.realm_id = root_realm
    ), attachments AS (
        INSERT INTO zerver_attachment (file_name, path_id, create_time, size, content_type, owner_id, realm_id)
        SELECT filename, realm_id || '/scoped-fixture/' || filename, now(), octet_length(filename),
            'text/plain', sender_id, realm_id
        FROM sample
        RETURNING id, file_name
    ), linked AS (
        INSERT INTO zerver_attachment_messages (attachment_id, message_id)
        SELECT attachments.id, sample.id FROM attachments JOIN sample ON sample.filename = attachments.file_name
        RETURNING message_id
    )
    UPDATE zerver_message SET has_attachment = true WHERE id IN (SELECT message_id FROM linked);
END
$seed$;
COMMIT;
