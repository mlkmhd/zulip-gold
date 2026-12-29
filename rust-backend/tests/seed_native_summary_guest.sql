-- Create a disposable guest and an author sharing no active recipients with that guest.
BEGIN;
SET LOCAL search_path = pg_catalog, zulip;
WITH owner AS MATERIALIZED (
    SELECT u.*, r.can_access_all_users_group_id AS visibility_group
    FROM zulip.zerver_userprofile AS u JOIN zulip.zerver_realm AS r ON r.id = u.realm_id
    WHERE r.string_id = '' AND u.role = 100
), identities AS (
    SELECT nextval('zulip.zerver_userprofile_id_seq')::integer AS id, fixture.* FROM (VALUES
        ('summary-guest@example.test', 'Native summary guest', 600),
        ('summary-hidden@example.test', 'Native hidden summary author', 400)
    ) AS fixture(email, name, role)
), inboxes AS (
    INSERT INTO zulip.zerver_recipient (type_id, type) SELECT id, 1 FROM identities RETURNING id, type_id
), accounts AS (
    INSERT INTO zulip.zerver_userprofile
    SELECT account.* FROM owner CROSS JOIN identities JOIN inboxes ON inboxes.type_id = identities.id
    CROSS JOIN LATERAL jsonb_populate_record(NULL::zulip.zerver_userprofile, to_jsonb(owner) || jsonb_build_object(
        'id', identities.id, 'recipient_id', inboxes.id, 'uuid', gen_random_uuid(),
        'email', CASE WHEN identities.role=400 THEN 'user' || identities.id || '@example.test' ELSE identities.email END,
        'delivery_email', identities.email, 'api_key', replace(gen_random_uuid()::text, '-', ''),
        'email_address_visibility', CASE WHEN identities.role=400 THEN 3 ELSE owner.email_address_visibility END,
        'full_name', identities.name, 'role', identities.role, 'is_superuser', false, 'password', '!'
    )) AS account RETURNING id, realm_id, role, email, delivery_email, api_key
), guests AS (
    SELECT accounts.* FROM accounts WHERE role = 600
), narrow_channel AS MATERIALIZED (
    SELECT channel.* FROM zulip.zerver_stream AS channel JOIN owner ON owner.realm_id = channel.realm_id
    WHERE channel.name = 'general'
), membership AS (
    INSERT INTO zulip.zerver_usergroupmembership (user_group_id, user_profile_id)
    SELECT everyone.usergroup_ptr_id, guests.id FROM guests
    JOIN zulip.zerver_namedusergroup AS everyone ON everyone.realm_id = guests.realm_id
    WHERE everyone.is_system_group AND everyone.name = 'role:everyone'
), subscription AS (
    INSERT INTO zulip.zerver_subscription (recipient_id, user_profile_id, active, is_user_active, is_muted, color, pin_to_top)
    SELECT narrow_channel.recipient_id, guests.id, true, true, false, '#76ce90', false
    FROM narrow_channel CROSS JOIN guests
), restricted AS (
    UPDATE zulip.zerver_realm AS r SET can_access_all_users_group_id = members.usergroup_ptr_id
    FROM owner JOIN zulip.zerver_namedusergroup AS members ON members.realm_id = owner.realm_id
    WHERE r.id = owner.realm_id AND members.is_system_group AND members.name = 'role:members'
), messages AS (
    INSERT INTO zulip.zerver_message (realm_id, sender_id, recipient_id, sending_client_id, subject, content,
        rendered_content, rendered_content_version, date_sent, is_channel_message, has_attachment, has_image, has_link)
    SELECT owner.realm_id, message.sender, narrow_channel.recipient_id, client.id, 'Native summary guest fixture', message.content,
        '<p>' || message.content || '</p>', 1, now(), true, false, false, false
    FROM owner CROSS JOIN narrow_channel CROSS JOIN zulip.zerver_client AS client
    CROSS JOIN LATERAL (
        SELECT id, 'Native summary from an inaccessible sender' FROM accounts WHERE role = 400
        UNION ALL SELECT owner.id, 'Native summary from an accessible sender'
    ) AS message(sender, content)
    WHERE client.name = 'website'
    RETURNING id
), receipts AS (
    INSERT INTO zulip.zerver_usermessage (user_profile_id, message_id, flags)
    SELECT guests.id, messages.id, 0 FROM guests CROSS JOIN messages
)
SELECT json_build_object('guest', guests.id, 'email', guests.email,
    'api_key', guests.api_key, 'visibility_group', owner.visibility_group,
    'hidden_user', hidden.id, 'hidden_email', hidden.delivery_email, 'hidden_api_key', hidden.api_key)
FROM guests CROSS JOIN owner CROSS JOIN accounts AS hidden WHERE hidden.role=400;
COMMIT;
