-- Organization and profile consent policy used by private data exports.
WITH realm AS MATERIALIZED (
    SELECT id, string_id FROM zulip.zerver_realm WHERE string_id = :'realm'
), consenting_humans AS MATERIALIZED (
    SELECT u.id FROM zulip.zerver_userprofile u
    JOIN realm r ON r.id = u.realm_id
    WHERE u.allow_private_data_export AND NOT u.is_bot
), consenting AS MATERIALIZED (
    SELECT u.id FROM zulip.zerver_userprofile u
    JOIN realm r ON r.id = u.realm_id
    WHERE u.allow_private_data_export
        OR (u.is_bot AND u.bot_owner_id IN (SELECT id FROM consenting_humans))
        OR (u.is_mirror_dummy AND NOT u.is_deleted)
),
bot_addresses(email) AS (
    VALUES ('notification-bot@zulip.com'), ('emailgateway@zulip.com'), ('welcome-bot@zulip.com')
), crossrealm_bots AS MATERIALIZED (
    SELECT u.id, address.email, u.is_active
    FROM zulip.zerver_userprofile u
    JOIN zulip.zerver_realm internal ON internal.id = u.realm_id
    JOIN bot_addresses address ON lower(u.email) = address.email
    WHERE internal.string_id = :'system_bot_realm' AND u.is_bot
        AND EXISTS (SELECT FROM realm WHERE string_id <> :'system_bot_realm')
), realm_profiles AS MATERIALIZED (
    SELECT u.id FROM zulip.zerver_userprofile u JOIN realm r ON r.id = u.realm_id
    WHERE lower(u.email) NOT IN (SELECT email FROM bot_addresses)
), private_profiles AS MATERIALIZED (
    SELECT u.id FROM zulip.zerver_userprofile u JOIN realm_profiles p ON p.id = u.id
    WHERE NOT u.is_mirror_dummy AND (:'export_scope' = 'full' OR (:'export_scope' = 'consent'
        AND u.id IN (SELECT id FROM consenting)))
), exported_profiles AS MATERIALIZED (
    SELECT id FROM realm_profiles
    UNION ALL
    SELECT id FROM crossrealm_bots
), consenting_recipients AS MATERIALIZED (
    SELECT subscriptions.recipient_id, bool_or(subscriptions.active) AS active
    FROM zulip.zerver_subscription subscriptions
    JOIN consenting ON consenting.id = subscriptions.user_profile_id
    GROUP BY subscriptions.recipient_id
), direct_groups AS MATERIALIZED (
    SELECT DISTINCT recipient.id AS recipient_id, h.id AS group_id
    FROM zulip.zerver_subscription subscriptions
    JOIN realm_profiles ON realm_profiles.id = subscriptions.user_profile_id
    JOIN zulip.zerver_recipient recipient ON recipient.id = subscriptions.recipient_id AND recipient.type = 3
    JOIN zulip.zerver_huddle h ON h.id = recipient.type_id AND h.recipient_id = recipient.id
    WHERE (:'export_scope' = 'full' OR (:'export_scope' = 'consent'
        AND recipient.id IN (SELECT recipient_id FROM consenting_recipients)))
        AND NOT EXISTS (
            SELECT FROM zulip.zerver_subscription participant
            WHERE participant.recipient_id = recipient.id
                AND participant.user_profile_id NOT IN (SELECT id FROM exported_profiles)
        )
),
