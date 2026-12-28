-- Each channel is locked and counted in its own transaction. The count takes
-- its snapshot after the lock is acquired so it sees committed subscriptions.
WITH scope AS (
    SELECT NULLIF(current_setting('zulip.subscriber_count_realm', true), '')::integer AS realm_id,
        statement_timestamp() - make_interval(
            hours => NULLIF(current_setting('zulip.subscriber_count_since_hours', true), '0')::integer
        ) AS cutoff
), changed_users AS (
    SELECT DISTINCT audit.modified_user_id AS id
    FROM zulip.zerver_realmauditlog AS audit CROSS JOIN scope
    WHERE audit.event_type IN (101, 102, 103, 104) AND audit.event_time >= scope.cutoff
        AND (scope.realm_id IS NULL OR audit.realm_id = scope.realm_id)
), changed_channels AS (
    SELECT audit.modified_stream_id AS id
    FROM zulip.zerver_realmauditlog AS audit CROSS JOIN scope
    WHERE audit.event_type IN (301, 302, 303) AND audit.event_time >= scope.cutoff
        AND (scope.realm_id IS NULL OR audit.realm_id = scope.realm_id)
    UNION
    SELECT recipient.type_id AS id
    FROM changed_users JOIN zulip.zerver_subscription AS subscription ON subscription.user_profile_id = changed_users.id
    JOIN zulip.zerver_recipient AS recipient ON recipient.id = subscription.recipient_id AND recipient.type = 2
)
SELECT format($command$
    BEGIN;
    DO $lock$
    BEGIN
        PERFORM id FROM zulip.zerver_stream WHERE id = %1$s FOR NO KEY UPDATE;
    END
    $lock$;
    WITH expected AS (
        SELECT count(*)::integer AS total
        FROM zulip.zerver_subscription AS subscription
        JOIN zulip.zerver_recipient AS recipient ON recipient.id = subscription.recipient_id
        WHERE recipient.type = 2 AND recipient.type_id = %1$s
            AND subscription.active AND subscription.is_user_active
    )
    UPDATE zulip.zerver_stream AS channel SET subscriber_count = expected.total FROM expected
    WHERE channel.id = %1$s AND channel.subscriber_count IS DISTINCT FROM expected.total;
    COMMIT;
$command$, channel.id)
FROM zulip.zerver_stream AS channel CROSS JOIN scope
WHERE (scope.realm_id IS NULL OR channel.realm_id = scope.realm_id)
    AND (scope.cutoff IS NULL OR channel.id IN (SELECT id FROM changed_channels))
ORDER BY channel.id
