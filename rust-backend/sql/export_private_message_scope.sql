-- Scope for the operator's consent-based or full message batch export.
WITH realm AS (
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
), members AS MATERIALIZED (
    SELECT u.id, NOT u.is_mirror_dummy AND (
        :'private_scope' = 'full' OR u.id IN (SELECT id FROM consenting)
    ) AS include_flags
    FROM zulip.zerver_userprofile u
    JOIN realm r ON r.id = u.realm_id
    WHERE lower(u.email) NOT IN (
        'notification-bot@zulip.com', 'emailgateway@zulip.com', 'welcome-bot@zulip.com'
    )
), senders AS MATERIALIZED (
    SELECT id FROM members
    UNION
    SELECT u.id FROM zulip.zerver_userprofile u
    JOIN zulip.zerver_realm internal ON internal.id = u.realm_id
    WHERE internal.string_id = :'system_bot_realm' AND u.is_bot
        AND EXISTS (SELECT FROM realm WHERE string_id <> :'system_bot_realm')
        AND lower(u.email) IN (
            'notification-bot@zulip.com', 'emailgateway@zulip.com', 'welcome-bot@zulip.com'
        )
), active_consented_recipients AS MATERIALIZED (
    SELECT DISTINCT subscriptions.recipient_id
    FROM zulip.zerver_subscription subscriptions
    JOIN consenting ON consenting.id = subscriptions.user_profile_id
    WHERE subscriptions.active
), channels AS MATERIALIZED (
    SELECT recipient.id, NOT s.history_public_to_subscribers AND :'private_scope' = 'consent' AS protected
    FROM zulip.zerver_stream s
    JOIN realm r ON r.id = s.realm_id
    JOIN zulip.zerver_recipient recipient ON recipient.type = 2 AND recipient.type_id = s.id
    WHERE :'private_scope' = 'full'
        OR (:'private_scope' = 'consent' AND (
            (NOT s.invite_only AND s.history_public_to_subscribers)
            OR recipient.id IN (SELECT recipient_id FROM active_consented_recipients)
        ))
), direct_groups AS MATERIALIZED (
    SELECT DISTINCT recipient.id
    FROM zulip.zerver_subscription subscriptions
    JOIN members ON members.id = subscriptions.user_profile_id
    JOIN zulip.zerver_recipient recipient ON recipient.id = subscriptions.recipient_id AND recipient.type = 3
    JOIN zulip.zerver_huddle h ON h.id = recipient.type_id AND h.recipient_id = recipient.id
    WHERE (:'private_scope' = 'full' OR (:'private_scope' = 'consent'
        AND recipient.id IN (SELECT recipient_id FROM active_consented_recipients)))
        AND NOT EXISTS (
            SELECT FROM zulip.zerver_subscription participant
            WHERE participant.recipient_id = recipient.id
                AND participant.user_profile_id NOT IN (SELECT id FROM senders)
        )
), messages AS MATERIALIZED (
    SELECT (row_number() OVER (ORDER BY m.id) - 1) / 1000 + 1 AS batch, m.id, m.sending_client_id
    FROM zulip.zerver_message m
    JOIN realm r ON r.id = m.realm_id
    LEFT JOIN channels c ON c.id = m.recipient_id
    WHERE m.sender_id IN (SELECT id FROM senders)
        AND (
            m.recipient_id IN (SELECT id FROM direct_groups)
            OR (c.id IS NOT NULL AND (
                NOT c.protected OR EXISTS (
                    SELECT FROM zulip.zerver_usermessage flags
                    JOIN consenting ON consenting.id = flags.user_profile_id
                    WHERE flags.message_id = m.id
                )
            ))
        )
)
