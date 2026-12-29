# Source with native bot creation and a running embedded bot worker.
(
    set -Eeuo pipefail
    trap 'printf "VirtualFs fixture failed at line %s\n" "$LINENO" >&2' ERR
    fixture="$scratch/virtual-fs"
    mkdir "$fixture"
    owner_auth="$scratch/embedded-bot-creation/owner-auth"
    jq -er '."rotation-member" | "user = \"" + .email + ":" + .key + "\""' \
        "$scratch/bot-rotation-fixtures" >"$fixture/member-auth"
    request() {
        local path=$1 auth=$2 status
        shift 2
        status=$(native_test_request "$fixture/headers" "$fixture/body" \
            --silent --show-error --noproxy '*' --max-time 35 --cacert "$certificate" \
            --resolve "$ZULIP_NATIVE_HOST:$ZULIP_NATIVE_HTTPS_PORT:127.0.0.1" --config "$auth" \
            "$@" "$ZULIP_NATIVE_BROWSER_ORIGIN/api/v1/$path")
        if [ "$status" != 200 ]; then
            printf 'Expected HTTP 200 for %s, received %s\n' "$path" "$status" >&2
            return 1
        fi
    }
    request bots "$owner_auth" --data-urlencode 'bot_type=4' \
        --data-urlencode 'full_name=Virtual Files' --data-urlencode 'short_name=virtual-files' \
        --data-urlencode 'service_name=virtual_fs'
    bot=$(jq -er '.user_id | numbers' "$fixture/body")

    run_command() {
        local auth=$1 content=$2 message
        request messages "$auth" --data-urlencode type=direct \
            --data-urlencode "to=[$bot]" --data-urlencode "content=$content"
        message=$(jq -er '.id | numbers' "$fixture/body")
        for attempt in {1..100}; do
            if [ "$(query --set=message="$message" <<'SQL'
SELECT handled FROM zulip.native_outgoing_webhook WHERE message_id=:message;
SQL
)" = t ]; then
                break
            fi
            sleep .2
        done
        query --set=message="$message" --set=bot="$bot" <<'SQL'
SELECT reply.content FROM zulip.zerver_message reply
JOIN zulip.zerver_message request ON request.recipient_id=reply.recipient_id
WHERE request.id=:message AND reply.id>:message AND reply.sender_id=:bot
ORDER BY reply.id LIMIT 1;
SQL
    }

    run_command "$owner_auth" 'write /notes Agenda fixture' | grep -Fxq 'file written'
    run_command "$owner_auth" 'read /notes' | grep -Fxq 'Agenda fixture'
    run_command "$fixture/member-auth" 'read /notes' | grep -Fxq 'ERROR: file does not exist'
    test "$(query --set=bot="$bot" <<'SQL'
SELECT count(*)=2
    AND count(*) FILTER (WHERE value::jsonb#>>'{/notes,content}'='Agenda fixture')=1
FROM zulip.zerver_botstoragedata WHERE bot_profile_id=:bot;
SQL
)" = t
    printf 'Native VirtualFs kept file contents across requests and isolated two conversations.\n'
)
