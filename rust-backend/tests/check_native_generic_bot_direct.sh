# Sourced by the native Compose fixture before rotating the ordinary bot's key.
(
    set -Eeuo pipefail
    fixture="$scratch/bot-rotation-fixtures"
    bot=$(jq -er '."rotation-bot".id | numbers' "$fixture")
    member=$(jq -er '."rotation-member".id | numbers' "$fixture")
    for account in rotation-bot rotation-member; do
        jq -er --arg name "$account" '.[$name] | "user = \"" + .email + ":" + .key + "\""' \
            "$fixture" >"$scratch/$account-direct-auth"
    done
    request() {
        local expected=$1 path=$2 status
        shift 2
        status=$(native_test_request "$scratch/bot-direct-headers" "$scratch/bot-direct-body" \
            --silent --show-error --max-time 35 --noproxy '*' --cacert "$certificate" \
            --resolve "$ZULIP_NATIVE_HOST:$ZULIP_NATIVE_HTTPS_PORT:127.0.0.1" \
            "$@" "$ZULIP_NATIVE_BROWSER_ORIGIN/api/v1/$path")
        if [ "$status" != "$expected" ]; then
            printf 'Expected HTTP %s, received %s for %s\n' "$expected" "$status" "$path" >&2
            return 1
        fi
    }
    member_auth=(--config "$scratch/rotation-member-direct-auth")
    bot_auth=(--config "$scratch/rotation-bot-direct-auth")
    request 200 register "${member_auth[@]}" --data-urlencode 'event_types=["message"]'
    member_queue=$(jq -er '.queue_id | strings' "$scratch/bot-direct-body")
    request 200 messages "${bot_auth[@]}" --data-urlencode type=direct --data-urlencode "to=[$member]" \
        --data-urlencode 'content=Native generic bot direct message' --data-urlencode read_by_sender=true
    outgoing=$(jq -er '.id | numbers' "$scratch/bot-direct-body")
    request 200 events "${member_auth[@]}" --get --data-urlencode "queue_id=$member_queue" \
        --data-urlencode last_event_id=-1
    jq -e --argjson message "$outgoing" --argjson bot "$bot" '
        any(.events[]; .type == "message" and .message.id == $message and .message.sender_id == $bot)
    ' "$scratch/bot-direct-body" >/dev/null
    request 200 messages "${member_auth[@]}" --data-urlencode type=direct \
        --data-urlencode 'to=rotation-bot@example.test' --data-urlencode 'content=Native generic bot reply'
    incoming=$(jq -er '.id | numbers' "$scratch/bot-direct-body")
    request 200 "messages/$incoming" "${bot_auth[@]}"
    jq -e --argjson member "$member" '
        .message.sender_id == $member and (.message.content | contains("Native generic bot reply"))
    ' "$scratch/bot-direct-body" >/dev/null
    test "$(query --set=outgoing="$outgoing" --set=incoming="$incoming" --set=bot="$bot" --set=member="$member" <<'SQL'
SELECT count(*) = 4
    AND bool_and(message.recipient_id = (SELECT recipient_id FROM zulip.zerver_message WHERE id = :outgoing))
    AND bool_and(receipt.user_profile_id IN (:bot, :member) AND (receipt.flags & 2048) <> 0)
    AND bool_or(message.id = :outgoing AND receipt.user_profile_id = :bot AND (receipt.flags & 1) <> 0)
FROM zulip.zerver_message AS message
JOIN zulip.zerver_usermessage AS receipt ON receipt.message_id = message.id
WHERE message.id IN (:outgoing, :incoming);
SQL
)" = t
    request 200 events "${member_auth[@]}" --request DELETE --data-urlencode "queue_id=$member_queue"
    printf 'Native generic bot direct messages used the same conversation, persisted receipts and delivered an event.\n'
)
