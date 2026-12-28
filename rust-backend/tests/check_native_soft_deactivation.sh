# Source from a running native installation fixture with its query helper.
query <rust-backend/tests/seed_native_soft_deactivation.sql >/dev/null
for restart in 1 2; do
    docker compose restart scheduled-worker
    for attempt in $(seq 1 30); do
        state=$(query <<'SQL'
SELECT EXISTS (
    SELECT FROM zulip.zerver_userprofile AS old
    JOIN zulip.zerver_message AS message ON message.id = old.last_active_message_id
    JOIN zulip.zerver_realmauditlog AS audit ON audit.modified_user_id = old.id AND audit.realm_id = old.realm_id
    WHERE old.email = 'soft-old@example.test' AND old.long_term_idle
        AND message.subject = 'Native soft deactivation fixture' AND message.content = 'Watermark fixture'
        AND audit.event_type = 121 AND audit.acting_user_id IS NULL
) AND EXISTS (
    SELECT FROM zulip.zerver_userprofile AS idle
    JOIN zulip.zerver_usermessage AS receipt ON receipt.user_profile_id = idle.id
    JOIN zulip.zerver_message AS message ON message.id = receipt.message_id AND message.id = idle.last_active_message_id
    WHERE idle.email = 'soft-idle@example.test' AND idle.long_term_idle AND receipt.flags = 0
        AND message.subject = 'Native soft deactivation fixture' AND message.content = 'Catch-up fixture'
);
SQL
)
        if [ "$state" = t ]; then break; fi
        sleep 1
    done
    test "$state" = t
done
test "$(query <<'SQL'
SELECT 3 = (
    SELECT count(*) FROM zulip.zerver_userprofile
    WHERE email IN ('soft-recent@example.test', 'soft-bot@example.test', 'soft-unknown@example.test') AND NOT long_term_idle
) AND 1 = (
    SELECT count(*) FROM zulip.zerver_realmauditlog AS audit
    JOIN zulip.zerver_userprofile AS account ON account.id = audit.modified_user_id
    WHERE account.email = 'soft-old@example.test' AND audit.event_type = 121
) AND NOT EXISTS (
    SELECT FROM zulip.zerver_realmauditlog AS audit
    JOIN zulip.zerver_userprofile AS account ON account.id = audit.modified_user_id
    WHERE account.email = 'soft-idle@example.test' AND audit.event_type = 120
);
SQL
)" = t
printf 'Native scheduled soft deactivation preserved recent accounts and caught up idle history.\n'
