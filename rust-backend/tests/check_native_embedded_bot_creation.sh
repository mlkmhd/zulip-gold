# Source with an enabled embedded bot worker and a native bot creation policy.
(
    set -Eeuo pipefail
    trap 'printf "Embedded bot creation fixture failed at line %s\n" "$LINENO" >&2' ERR
    mkdir "$scratch/embedded-bot-creation"
    fixture="$scratch/embedded-bot-creation"
    query --set=owner="$owner" <<'SQL' >"$fixture/owner-auth"
SELECT 'user = "' || delivery_email || ':' || api_key || '"'
FROM zulip.zerver_userprofile WHERE delivery_email=:'owner' AND role=100;
SQL
    jq -er '."rotation-guest" | "user = \"" + .email + ":" + .key + "\""' \
        "$scratch/bot-rotation-fixtures" >"$fixture/guest-auth"
    request() {
        local expected=$1 path=$2 status
        shift 2
        status=$(native_test_request "$fixture/headers" "$fixture/body" \
            --silent --show-error --noproxy '*' --max-time 35 --cacert "$certificate" \
            --resolve "$ZULIP_NATIVE_HOST:$ZULIP_NATIVE_HTTPS_PORT:127.0.0.1" \
            "$@" "$ZULIP_NATIVE_BROWSER_ORIGIN/api/v1/$path")
        if [ "$status" != "$expected" ]; then
            printf 'Expected HTTP %s, received %s for %s\n' "$expected" "$status" "$path" >&2
            return 1
        fi
    }
    request 200 register --config "$fixture/owner-auth" \
        --data-urlencode 'event_types=["realm_embedded_bots"]'
    jq -e 'any(.realm_embedded_bots[]; .name=="helloworld" and .config=={})' "$fixture/body" >/dev/null
    queue=$(jq -er '.queue_id | strings' "$fixture/body")
    request 200 events --config "$fixture/owner-auth" --request DELETE --data-urlencode "queue_id=$queue"
    request 400 bots --config "$fixture/guest-auth" --data-urlencode 'bot_type=4' \
        --data-urlencode 'full_name=Guest Hello World' --data-urlencode 'short_name=guest-hello' \
        --data-urlencode 'service_name=helloworld'
    request 200 bots --config "$fixture/owner-auth" --data-urlencode 'bot_type=4' \
        --data-urlencode 'full_name=New Hello World Bot' --data-urlencode 'short_name=new-hello' \
        --data-urlencode 'service_name=helloworld' --data-urlencode 'config_data={}'
    bot=$(jq -er 'select(.default_all_public_streams == false and (.api_key | length == 32)) | .user_id | numbers' \
        "$fixture/body")
    test "$(query --set=bot="$bot" --set=owner="$owner" <<'SQL'
SELECT bot.is_bot AND bot.bot_type=4 AND bot.is_active AND service.base_url=''
    AND service.name='helloworld' AND service.interface=1 AND length(service.token)=32
FROM zulip.zerver_userprofile bot
JOIN zulip.zerver_userprofile owner ON owner.id=bot.bot_owner_id AND owner.delivery_email=:'owner'
JOIN zulip.zerver_service service ON service.user_profile_id=bot.id
WHERE bot.id=:bot;
SQL
)" = t

    request 200 messages --config "$fixture/owner-auth" --data-urlencode type=direct \
        --data-urlencode "to=[$bot]" --data-urlencode 'content=Send a message to the newly created bot'
    message=$(jq -er '.id | numbers' "$fixture/body")
    for attempt in {1..100}; do
        handled=$(query --set=message="$message" --set=bot="$bot" <<'SQL'
SELECT count(*)=1 AND bool_and(reply.content='beep boop' AND job.handled)
FROM zulip.native_outgoing_webhook job
JOIN zulip.zerver_message original ON original.id=job.message_id
JOIN zulip.zerver_message reply ON reply.recipient_id=original.recipient_id AND reply.sender_id=:bot
WHERE original.id=:message;
SQL
)
        if [ "$handled" = t ]; then
            break
        fi
        sleep .2
    done
    test "$handled" = t
    printf 'Native API clients can create and send messages to Hello World bots.\n'
)
