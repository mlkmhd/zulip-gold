BEGIN;
SET LOCAL search_path = pg_catalog, zulip;
WITH owner AS MATERIALIZED (
    SELECT account.*, realm.waiting_period_threshold AS previous_waiting_period,
        realm.workplace_users_group_id AS previous_workplace_group
    FROM zulip.zerver_userprofile AS account
    JOIN zulip.zerver_realm AS realm ON realm.id = account.realm_id
    WHERE realm.string_id = '' AND account.role = 100
), groups AS MATERIALIZED (
    SELECT full_group.usergroup_ptr_id AS full_members, members.usergroup_ptr_id AS members,
        nobody.usergroup_ptr_id AS nobody, owner.realm_id, owner.previous_waiting_period, owner.previous_workplace_group
    FROM owner CROSS JOIN zulip.zerver_namedusergroup AS full_group
    JOIN zulip.zerver_namedusergroup AS members ON members.realm_id = full_group.realm_id
        AND members.name = 'role:members' AND members.is_system_group
    JOIN zulip.zerver_namedusergroup AS nobody ON nobody.realm_id = full_group.realm_id
        AND nobody.name = 'role:nobody' AND nobody.is_system_group
    WHERE full_group.realm_id = owner.realm_id AND full_group.name = 'role:fullmembers' AND full_group.is_system_group
), realm_policy AS (
    UPDATE zulip.zerver_realm AS realm SET waiting_period_threshold = 10,
        workplace_users_group_id = groups.full_members
    FROM groups WHERE realm.id = groups.realm_id
), identities AS MATERIALIZED (
    SELECT nextval('zulip.zerver_userprofile_id_seq')::integer AS id, fixture.* FROM (VALUES
        ('promotion', 20), ('demotion', 1), ('provisional', 2)
    ) AS fixture(name, days_joined)
), inboxes AS (
    INSERT INTO zulip.zerver_recipient (type_id, type) SELECT id, 1 FROM identities RETURNING id, type_id
), accounts AS (
    INSERT INTO zulip.zerver_userprofile
    SELECT account.* FROM owner CROSS JOIN identities JOIN inboxes ON inboxes.type_id = identities.id
    CROSS JOIN LATERAL jsonb_populate_record(NULL::zulip.zerver_userprofile, to_jsonb(owner) || jsonb_build_object(
        'id', identities.id, 'recipient_id', inboxes.id, 'uuid', gen_random_uuid(),
        'email', 'full-' || identities.name || '@example.test',
        'delivery_email', 'full-' || identities.name || '@example.test',
        'api_key', replace(gen_random_uuid()::text, '-', ''), 'full_name', 'Full member ' || identities.name,
        'role', 400, 'is_superuser', false, 'password', '!', 'date_joined', now() - make_interval(days => identities.days_joined)
    )) AS account RETURNING id, email, api_key
), memberships AS (
    INSERT INTO zulip.zerver_usergroupmembership (user_group_id, user_profile_id)
    SELECT groups.members, accounts.id FROM groups CROSS JOIN accounts
    UNION ALL SELECT groups.full_members, accounts.id FROM groups CROSS JOIN accounts
    WHERE accounts.email = 'full-demotion@example.test'
), template AS MATERIALIZED (
    SELECT channel.*, nextval('zulip.zerver_stream_id_seq') AS test_id
    FROM zulip.zerver_stream AS channel JOIN groups ON groups.realm_id = channel.realm_id
    WHERE channel.name = 'general'
), recipient AS (
    INSERT INTO zulip.zerver_recipient (type, type_id) SELECT 2, test_id FROM template RETURNING id
), dedicated AS (
    INSERT INTO zulip.zerver_stream
    SELECT channel.* FROM template CROSS JOIN recipient CROSS JOIN groups
    CROSS JOIN LATERAL jsonb_populate_record(NULL::zulip.zerver_stream, to_jsonb(template) || jsonb_build_object(
        'id', template.test_id, 'name', 'Native full members fixture', 'recipient_id', recipient.id,
        'is_recently_active', false, 'first_message_id', NULL, 'subscriber_count', 0,
        'invite_only', true, 'history_public_to_subscribers', false, 'is_web_public', false,
        'can_add_subscribers_group_id', groups.nobody, 'can_administer_channel_group_id', groups.nobody,
        'can_subscribe_group_id', groups.full_members
    )) AS channel RETURNING id
)
SELECT json_build_object('channel', dedicated.id, 'group', groups.full_members,
    'realm', groups.realm_id, 'waiting_period', groups.previous_waiting_period,
    'workplace_group', groups.previous_workplace_group, 'accounts',
    (SELECT json_object_agg(split_part(email, '@', 1), json_build_object('id', id, 'email', email, 'key', api_key)) FROM accounts))
FROM dedicated CROSS JOIN groups;
COMMIT;
