WITH owner AS MATERIALIZED (
    SELECT account.* FROM zulip.zerver_userprofile AS account
    JOIN zulip.zerver_realm AS realm ON realm.id = account.realm_id
    WHERE realm.string_id = '' AND account.role = 100
), auth AS (
    INSERT INTO zulip.zerver_realmauthenticationmethod (realm_id, name) SELECT realm_id, 'GitHub' FROM owner
    ON CONFLICT DO NOTHING
), identities AS MATERIALIZED (
    SELECT nextval('zulip.zerver_userprofile_id_seq')::integer AS id, fixture.* FROM (VALUES
        ('github-alternate@example.test', 'GitHub alternate account'),
        ('github-unverified@example.test', 'GitHub unverified account')
    ) AS fixture(email, name)
), inboxes AS (
    INSERT INTO zulip.zerver_recipient (type_id, type) SELECT id, 1 FROM identities RETURNING id, type_id
), accounts AS (
    INSERT INTO zulip.zerver_userprofile
    SELECT account.* FROM owner CROSS JOIN identities JOIN inboxes ON inboxes.type_id = identities.id
    CROSS JOIN LATERAL jsonb_populate_record(NULL::zulip.zerver_userprofile, to_jsonb(owner) || jsonb_build_object(
        'id', identities.id, 'recipient_id', inboxes.id, 'uuid', gen_random_uuid(),
        'email', identities.email, 'delivery_email', identities.email, 'api_key', replace(gen_random_uuid()::text, '-', ''),
        'full_name', identities.name, 'role', 400, 'is_superuser', false, 'password', '!',
        'last_login', NULL
    )) AS account RETURNING id, realm_id, email
)
INSERT INTO zulip.zerver_alertword (user_profile_id, realm_id, word)
SELECT id, realm_id, 'github-alternate-fixture' FROM accounts WHERE email = 'github-alternate@example.test'
RETURNING user_profile_id;
