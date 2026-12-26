-- Shared scope for public message batches and message-linked organization history.
WITH realm AS (
    SELECT id, string_id FROM zulip.zerver_realm WHERE string_id = :'realm'
), members AS MATERIALIZED (
    SELECT u.id, NOT u.is_mirror_dummy AND u.email_address_visibility <> 4 AS include_flags
    FROM zulip.zerver_userprofile AS u
    JOIN realm AS r ON u.realm_id = r.id
    WHERE u.email NOT IN (
        'notification-bot@zulip.com', 'emailgateway@zulip.com', 'welcome-bot@zulip.com'
    )
), senders AS (
    SELECT id FROM members
    UNION ALL
    SELECT u.id
    FROM zulip.zerver_userprofile AS u
    WHERE EXISTS (SELECT FROM realm WHERE string_id <> :'system_bot_realm')
      AND lower(u.email) IN (
          'notification-bot@zulip.com', 'emailgateway@zulip.com', 'welcome-bot@zulip.com'
      )
), messages AS MATERIALIZED (
    SELECT (row_number() OVER (ORDER BY m.id) - 1) / 1000 + 1 AS batch, m.id, m.sending_client_id
    FROM zulip.zerver_message AS m
    JOIN realm AS r ON r.id = m.realm_id
    JOIN zulip.zerver_recipient AS recipient ON recipient.id = m.recipient_id
    JOIN zulip.zerver_stream AS s ON s.id = recipient.type_id AND s.realm_id = r.id
    WHERE recipient.type = 2 AND NOT s.invite_only
      AND m.sender_id IN (SELECT id FROM senders)
), consenting AS (
    SELECT id FROM members WHERE false
), scheduled_attachment_links AS (
    SELECT NULL::bigint AS attachment_id, NULL::bigint AS scheduled_id WHERE false
), private_clients AS (
    SELECT NULL::integer AS id WHERE false
)
