# Source with the native bot creation API and TLS Giphy fixture running.
(
    set -Eeuo pipefail
    trap 'printf "Giphy creation fixture failed at line %s\n" "$LINENO" >&2' ERR
    fixture="$scratch/giphy-creation"
    mkdir "$fixture"
    owner_auth="$scratch/embedded-bot-creation/owner-auth"
    request() {
        local expected=$1 path=$2 status
        shift 2
        status=$(native_test_request "$fixture/headers" "$fixture/body" \
            --silent --show-error --noproxy '*' --max-time 35 --cacert "$certificate" \
            --resolve "$ZULIP_NATIVE_HOST:$ZULIP_NATIVE_HTTPS_PORT:127.0.0.1" --config "$owner_auth" \
            "$@" "$ZULIP_NATIVE_BROWSER_ORIGIN/api/v1/$path")
        if [ "$status" != "$expected" ]; then
            printf 'Expected HTTP %s for %s, received %s\n' "$expected" "$path" "$status" >&2
            return 1
        fi
    }
    create() {
        request "$1" bots --data-urlencode 'bot_type=4' --data-urlencode 'service_name=giphy' \
            --data-urlencode 'full_name=Created Giphy Fixture' --data-urlencode 'short_name=created-giphy' \
            --data-urlencode "config_data=$2"
    }
    create 400 '{"key":"invalid-fixture-key"}'
    jq -e '.msg == "Invalid configuration data!"' "$fixture/body" >/dev/null
    test "$(query -c "SELECT count(*) FROM zulip.zerver_userprofile WHERE delivery_email='created-giphy-bot@example.test'")" = 0
    create 200 '{"key":"fixture-key"}'
    bot=$(jq -er '.user_id | numbers' "$fixture/body")
    test "$(query --set=bot="$bot" <<'SQL'
SELECT count(*)=1 AND bool_and(config.value='fixture-key' AND service.name='giphy')
FROM zulip.zerver_botconfigdata AS config
JOIN zulip.zerver_service AS service ON service.user_profile_id=config.bot_profile_id
WHERE config.bot_profile_id=:bot AND config.key='key';
SQL
)" = t
    request 200 messages --data-urlencode type=direct --data-urlencode "to=[$bot]" --data-urlencode 'content=cat'
    message=$(jq -er '.id | numbers' "$fixture/body")
    for attempt in {1..100}; do
        reply=$(query --set=message="$message" --set=bot="$bot" <<'SQL'
SELECT reply.content FROM zulip.zerver_message AS request
JOIN zulip.zerver_message AS reply ON reply.recipient_id=request.recipient_id AND reply.id>request.id
WHERE request.id=:message AND reply.sender_id=:bot ORDER BY reply.id LIMIT 1;
SQL
        )
        if [ -n "$reply" ]; then break; fi
        sleep .2
    done
    test "$reply" = '[Click to enlarge](https://media.giphy.com/translated.gif)[](/static/images/interactive-bot/giphy/powered-by-giphy.png)'
    printf 'Native Giphy creation rejected an invalid key and delivered a reply with the saved key.\n'
)
