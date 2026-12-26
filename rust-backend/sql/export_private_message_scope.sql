-- Scope for the operator's consent-based or full message batch export.
members AS MATERIALIZED (
    SELECT u.id, NOT u.is_mirror_dummy AND (
        :'export_scope' = 'full' OR u.id IN (SELECT id FROM consenting)
    ) AS include_flags
    FROM zulip.zerver_userprofile u JOIN realm_profiles ON realm_profiles.id = u.id
), channels AS MATERIALIZED (
    SELECT recipient.id, NOT s.history_public_to_subscribers AND :'export_scope' = 'consent' AS protected
    FROM zulip.zerver_stream s
    JOIN realm r ON r.id = s.realm_id
    JOIN zulip.zerver_recipient recipient ON recipient.type = 2 AND recipient.type_id = s.id
    WHERE :'export_scope' = 'full'
        OR (:'export_scope' = 'consent' AND (
            (NOT s.invite_only AND s.history_public_to_subscribers)
            OR recipient.id IN (SELECT recipient_id FROM consenting_recipients WHERE active)
        ))
), messages AS MATERIALIZED (
    SELECT (row_number() OVER (ORDER BY m.id) - 1) / 1000 + 1 AS batch, m.id, m.sending_client_id
    FROM zulip.zerver_message m
    JOIN realm r ON r.id = m.realm_id
    LEFT JOIN channels c ON c.id = m.recipient_id
    WHERE m.sender_id IN (SELECT id FROM exported_profiles)
        AND (
            (m.recipient_id IN (SELECT recipient_id FROM direct_groups) AND (:'export_scope' = 'full'
                OR m.recipient_id IN (SELECT recipient_id FROM consenting_recipients WHERE active)))
            OR (c.id IS NOT NULL AND (
                NOT c.protected OR EXISTS (
                    SELECT FROM zulip.zerver_usermessage flags
                    JOIN consenting ON consenting.id = flags.user_profile_id
                    WHERE flags.message_id = m.id
                )
            ))
        )
), scheduled AS MATERIALIZED (
    SELECT a.id, a.sending_client_id FROM zulip.zerver_scheduledmessage a
    JOIN realm r ON r.id = a.realm_id
    JOIN zulip.zerver_recipient recipient ON recipient.id = a.recipient_id
    WHERE :'include_scheduled'::boolean
        AND (:'export_scope' = 'full' OR a.sender_id IN (SELECT id FROM consenting))
        AND a.sender_id IN (SELECT id FROM exported_profiles)
        AND ((recipient.type = 2 AND EXISTS (
            SELECT FROM zulip.zerver_stream channel
            WHERE channel.id = recipient.type_id AND channel.realm_id = r.id
        )) OR recipient.id IN (SELECT recipient_id FROM direct_groups))
)
