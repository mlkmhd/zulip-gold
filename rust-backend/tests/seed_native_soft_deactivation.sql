-- Keep active, idle, recent, and bot fixtures in the same organization.
BEGIN;
SET LOCAL search_path = pg_catalog, zulip;
WITH owner AS MATERIALIZED (
    SELECT account.* FROM zulip.zerver_userprofile AS account
    JOIN zulip.zerver_realm AS realm ON realm.id = account.realm_id
    WHERE realm.string_id = '' AND account.role = 100
), identities AS MATERIALIZED (
    SELECT nextval('zulip.zerver_userprofile_id_seq')::integer AS id, fixture.* FROM (VALUES
        ('old', false, false), ('recent', false, false), ('bot', true, false),
        ('idle', false, true), ('unknown', false, false)
    ) AS fixture(name, bot, idle)
), channel AS MATERIALIZED (
    SELECT channel.* FROM zulip.zerver_stream AS channel JOIN owner ON owner.realm_id = channel.realm_id
    WHERE channel.name = 'general'
), inboxes AS (
    INSERT INTO zulip.zerver_recipient (type_id, type) SELECT id, 1 FROM identities RETURNING id, type_id
), messages AS (
    INSERT INTO zulip.zerver_message (realm_id, sender_id, recipient_id, sending_client_id, subject, content,
        rendered_content, rendered_content_version, date_sent, is_channel_message, has_attachment, has_image, has_link)
    SELECT owner.realm_id, owner.id, channel.recipient_id, client.id, 'Native soft deactivation fixture',
        fixture.content, '<p>' || fixture.content || '</p>', 1, now(), true, false, false, false
    FROM owner CROSS JOIN channel CROSS JOIN zulip.zerver_client AS client
    CROSS JOIN (VALUES (1, 'Watermark fixture'), (2, 'Catch-up fixture')) AS fixture(position, content)
    WHERE client.name = 'website' ORDER BY fixture.position
    RETURNING id, content
), accounts AS (
    INSERT INTO zulip.zerver_userprofile
    SELECT account.* FROM owner CROSS JOIN identities JOIN inboxes ON inboxes.type_id = identities.id
    CROSS JOIN LATERAL jsonb_populate_record(NULL::zulip.zerver_userprofile, to_jsonb(owner) || jsonb_build_object(
        'id', identities.id, 'recipient_id', inboxes.id, 'uuid', gen_random_uuid(),
        'email', 'soft-' || identities.name || '@example.test',
        'delivery_email', 'soft-' || identities.name || '@example.test',
        'api_key', replace(gen_random_uuid()::text, '-', ''), 'full_name', 'Soft fixture ' || identities.name,
        'role', 400, 'is_superuser', false, 'password', '!', 'is_bot', identities.bot,
        'bot_type', CASE WHEN identities.bot THEN 1 END,
        'bot_owner_id', CASE WHEN identities.bot THEN owner.id END,
        'long_term_idle', identities.idle, 'last_active_message_id', CASE WHEN identities.idle THEN (SELECT min(id) FROM messages) END
    )) AS account RETURNING id, email, realm_id
), old_activity AS (
    INSERT INTO zulip.zerver_useractivity (user_profile_id, client_id, query, count, last_visit)
    SELECT accounts.id, client.id, 'soft_fixture', 1, now() - interval '30 days'
    FROM accounts CROSS JOIN zulip.zerver_client AS client
    WHERE client.name = 'website' AND accounts.email IN (
        'soft-old@example.test', 'soft-recent@example.test', 'soft-bot@example.test'
    )
), recent_activity AS (
    INSERT INTO zulip.zerver_useractivity (user_profile_id, client_id, query, count, last_visit)
    SELECT accounts.id, client.id, 'soft_fixture_recent', 1, now() - interval '1 day'
    FROM accounts CROSS JOIN zulip.zerver_client AS client
    WHERE client.name = 'website' AND accounts.email = 'soft-recent@example.test'
), subscription AS (
    INSERT INTO zulip.zerver_subscription (recipient_id, user_profile_id, active, is_user_active, is_muted, color, pin_to_top)
    SELECT channel.recipient_id, accounts.id, true, true, false, '#76ce90', false
    FROM channel CROSS JOIN accounts WHERE accounts.email = 'soft-idle@example.test'
), audit AS (
    INSERT INTO zulip.zerver_realmauditlog (realm_id, modified_user_id, modified_stream_id, event_type,
        event_last_message_id, event_time, backfilled, extra_data)
    SELECT accounts.realm_id, accounts.id, channel.id, 301, (SELECT min(id) FROM messages), now(), false, '{}'
    FROM accounts CROSS JOIN channel WHERE accounts.email = 'soft-idle@example.test'
)
INSERT INTO zulip.zerver_usermessage (user_profile_id, message_id, flags)
SELECT accounts.id, (SELECT min(id) FROM messages), 0
FROM accounts WHERE accounts.email IN ('soft-old@example.test', 'soft-idle@example.test');
COMMIT;
