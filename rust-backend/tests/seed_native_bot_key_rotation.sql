-- Create disposable accounts after the remaining installation checks have run.
WITH owner AS MATERIALIZED (
    SELECT account.* FROM zulip.zerver_userprofile AS account
    JOIN zulip.zerver_realm AS realm ON realm.id = account.realm_id
    WHERE realm.string_id = '' AND account.role = 100
), identities AS MATERIALIZED (
    SELECT nextval('zulip.zerver_userprofile_id_seq')::integer AS id, fixture.* FROM (VALUES
        ('rotation-bot', 'Native rotation bot', 400, true),
        ('rotation-admin', 'Native rotation administrator', 200, false),
        ('rotation-member', 'Native rotation member', 400, false),
        ('rotation-guest', 'Native rotation guest', 600, false)
    ) AS fixture(name, full_name, role, bot)
), inboxes AS (
    INSERT INTO zulip.zerver_recipient (type_id, type) SELECT id, 1 FROM identities RETURNING id, type_id
), accounts AS (
    INSERT INTO zulip.zerver_userprofile
    SELECT account.* FROM owner CROSS JOIN identities JOIN inboxes ON inboxes.type_id = identities.id
    CROSS JOIN LATERAL jsonb_populate_record(NULL::zulip.zerver_userprofile, to_jsonb(owner) || jsonb_build_object(
        'id', identities.id, 'recipient_id', inboxes.id, 'uuid', gen_random_uuid(),
        'email', identities.name || '@example.test', 'delivery_email', identities.name || '@example.test',
        'api_key', replace(gen_random_uuid()::text, '-', ''), 'full_name', identities.full_name,
        'role', identities.role, 'is_superuser', false, 'password', '!', 'is_bot', identities.bot,
        'bot_type', CASE WHEN identities.bot THEN 1 END,
        'bot_owner_id', CASE WHEN identities.bot THEN owner.id END,
        'can_create_users', identities.bot
    )) AS account RETURNING id, email, api_key, is_bot
), devices AS (
    INSERT INTO zulip.zerver_device (user_id, push_key_id, push_token_id)
    SELECT id, 727272, id FROM accounts WHERE is_bot OR email = 'rotation-member@example.test'
), tokens AS (
    INSERT INTO zulip.zerver_pushdevicetoken (user_id, token, kind, last_updated)
    SELECT id, split_part(email, '@', 1), 1, now() FROM accounts
    WHERE is_bot OR email = 'rotation-member@example.test'
)
SELECT json_object_agg(split_part(email, '@', 1), json_build_object('id', id, 'email', email, 'key', api_key))
FROM accounts;
