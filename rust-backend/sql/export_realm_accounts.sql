-- Project organization accounts and channel subscriptions for an export.
manifest AS MATERIALIZED (
    SELECT :'account_fields'::jsonb AS data
), bot_addresses(email) AS (
    VALUES ('notification-bot@zulip.com'), ('emailgateway@zulip.com'), ('welcome-bot@zulip.com')
), crossrealm_bots AS MATERIALIZED (
    SELECT u.id, address.email, u.is_active
    FROM zulip.zerver_userprofile AS u
    JOIN zulip.zerver_realm AS system_realm ON system_realm.id = u.realm_id
    JOIN bot_addresses AS address ON lower(u.email) = address.email
    WHERE system_realm.string_id = :'system_bot_realm' AND u.is_bot
        AND EXISTS (SELECT FROM realm WHERE string_id <> :'system_bot_realm')
), preferences AS MATERIALIZED (
    SELECT CASE WHEN count(*) = jsonb_array_length(manifest.data->'default_preferences')
        THEN jsonb_object_agg(field.key, field.value)
    END AS fields
    FROM zulip.zerver_realmuserdefault AS d JOIN realm AS r ON r.id = d.realm_id
    CROSS JOIN manifest
    CROSS JOIN LATERAL jsonb_each(to_jsonb(d)) AS field
    WHERE manifest.data->'default_preferences' ? field.key
    GROUP BY manifest.data
), profiles AS MATERIALIZED (
    SELECT u.id, NOT policy.scrub AS private_preferences, status.is_active, status.is_mirror_dummy,
        to_jsonb(u) || CASE WHEN policy.scrub THEN (SELECT fields FROM preferences) ELSE '{}'::jsonb END
        || jsonb_build_object(
            'delivery_email', redacted.delivery_email,
            'email', CASE WHEN policy.redact_email AND lower(u.email) = lower(u.delivery_email)
                THEN redacted.delivery_email ELSE u.email END,
            'is_active', status.is_active,
            'is_mirror_dummy', status.is_mirror_dummy,
            -- The archive reader expects these keys and discards their values.
            'groups', '[]'::jsonb,
            'user_permissions', '[]'::jsonb
        ) AS fields
    FROM zulip.zerver_userprofile AS u JOIN realm AS r ON r.id = u.realm_id
    LEFT JOIN consenting ON consenting.id = u.id
    CROSS JOIN LATERAL (
        SELECT CASE :'export_scope' WHEN 'full' THEN false
            WHEN 'consent' THEN consenting.id IS NULL ELSE true END AS scrub
    ) AS privacy
    CROSS JOIN LATERAL (
        SELECT privacy.scrub,
            privacy.scrub AND u.email_address_visibility = 4 AS redact_email,
            privacy.scrub AND (CASE :'export_scope'
                WHEN 'consent' THEN u.is_active ELSE u.email_address_visibility = 4 END) AS make_dummy
    ) AS policy
    CROSS JOIN LATERAL (
        SELECT u.is_active AND NOT policy.make_dummy AS is_active,
            u.is_mirror_dummy OR policy.make_dummy AS is_mirror_dummy
    ) AS status
    CROSS JOIN LATERAL (
        SELECT CASE WHEN policy.redact_email THEN
            'exported-user-' || replace(gen_random_uuid()::text, '-', '') || '@example.invalid'
            ELSE u.delivery_email
        END AS delivery_email
    ) AS redacted
    WHERE lower(u.email) NOT IN (SELECT email FROM bot_addresses)
), subscribers AS (
    SELECT id, is_active, private_preferences FROM profiles
    UNION ALL
    SELECT id, is_active, :'export_scope' = 'full' FROM crossrealm_bots
), records(table_name, id, fields) AS (
    SELECT 'zerver_customprofilefieldvalue', v.id, to_jsonb(v)
    FROM zulip.zerver_customprofilefieldvalue AS v
    JOIN profiles AS p ON p.id = v.user_profile_id
    JOIN zulip.zerver_customprofilefield AS field ON field.id = v.field_id
    JOIN realm AS r ON r.id = field.realm_id
    UNION ALL
    SELECT 'zerver_subscription', subscription.id, CASE WHEN subscriber.private_preferences
        THEN to_jsonb(subscription)
        ELSE jsonb_build_object(
        'id', subscription.id, 'user_profile_id', subscription.user_profile_id,
        'recipient_id', subscription.recipient_id, 'active', subscription.active,
        'is_user_active', subscription.is_user_active AND subscriber.is_active,
        'is_muted', false, 'pin_to_top', false, 'color', '#c2c2c2',
        'desktop_notifications', NULL, 'audible_notifications', NULL,
        'push_notifications', NULL, 'email_notifications', NULL, 'wildcard_mentions_notify', NULL
    ) END
    FROM zulip.zerver_subscription AS subscription
    JOIN subscribers AS subscriber ON subscriber.id = subscription.user_profile_id
    JOIN zulip.zerver_recipient AS recipient ON recipient.id = subscription.recipient_id
    JOIN zulip.zerver_stream AS channel ON channel.id = recipient.type_id
    JOIN realm AS r ON r.id = channel.realm_id
    WHERE recipient.type = 2
    UNION ALL
    SELECT CASE WHEN is_mirror_dummy THEN 'zerver_userprofile_mirrordummy'
        ELSE 'zerver_userprofile' END, id, fields
    FROM profiles
    UNION ALL
    SELECT 'zerver_userprofile_crossrealm', id, jsonb_build_object(
        'id', id, 'email', email, 'recipient_id', NULL
    )
    FROM crossrealm_bots
), definitions AS MATERIALIZED (
    SELECT entry.key AS table_name, entry.value AS spec
    FROM manifest CROSS JOIN LATERAL jsonb_each(manifest.data->'tables') AS entry
    UNION ALL
    SELECT 'zerver_userprofile_mirrordummy', data->'tables'->'zerver_userprofile'
    FROM manifest
)
