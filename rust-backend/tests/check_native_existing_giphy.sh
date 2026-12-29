# Source with a running embedded bot worker and a matching TLS Giphy fixture.
(
    set -Eeuo pipefail
    trap 'printf "Giphy fixture failed at line %s\n" "$LINENO" >&2' ERR
    fixture="$scratch/giphy"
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
    bot=$(query <<'SQL'
WITH original AS MATERIALIZED (
    SELECT account.*, nextval('zulip.zerver_userprofile_id_seq')::integer AS new_id
    FROM zulip.zerver_userprofile account WHERE email='rotation-bot@example.test'
), inbox AS (
    INSERT INTO zulip.zerver_recipient (type_id,type)
    SELECT new_id,1 FROM original RETURNING id,type_id
), account AS (
    INSERT INTO zulip.zerver_userprofile
    SELECT bot.* FROM original JOIN inbox ON inbox.type_id=original.new_id
    CROSS JOIN LATERAL jsonb_populate_record(NULL::zulip.zerver_userprofile, to_jsonb(original) || jsonb_build_object(
        'id',original.new_id,'recipient_id',inbox.id,'uuid',gen_random_uuid(),
        'email','giphy-bot@example.test','delivery_email','giphy-bot@example.test',
        'api_key',replace(gen_random_uuid()::text,'-',''),'full_name','Giphy fixture',
        'bot_type',4,'can_create_users',false
    )) bot RETURNING id
), service AS (
    INSERT INTO zulip.zerver_service (name,base_url,token,interface,user_profile_id)
    SELECT 'giphy','','',1,id FROM account
)
INSERT INTO zulip.zerver_botconfigdata (key,value,bot_profile_id)
SELECT 'key','fixture-key',id FROM account RETURNING bot_profile_id;
SQL
    )
    test -n "$bot"

    curl --silent --show-error --fail --noproxy '*' --max-time 35 --cacert "$certificate" \
        --resolve "$ZULIP_NATIVE_HOST:$ZULIP_NATIVE_HTTPS_PORT:127.0.0.1" \
        "$ZULIP_NATIVE_BROWSER_ORIGIN/static/images/interactive-bot/giphy/powered-by-giphy.png" \
        >"$fixture/attribution.png"
    cmp "static/images/interactive-bot/giphy/powered-by-giphy.png" "$fixture/attribution.png"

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

    run_command "$owner_auth" 'cat' \
        | grep -Fxq '[Click to enlarge](https://media.giphy.com/translated.gif)[](/static/images/interactive-bot/giphy/powered-by-giphy.png)'
    test "$(query --set=bot="$bot" <<'SQL'
SELECT count(*)=1 AND bool_and(rendered_content LIKE '%alt="Powered by Giphy"%')
FROM zulip.zerver_message WHERE sender_id=:bot;
SQL
)" = t
    run_command "$fixture/member-auth" 'nothing' \
        | grep -Fxq 'Sorry, I don'"'"'t have a GIF for "nothing"! :astonished:'
    printf 'Native Giphy used the saved API key and delivered the provider result and empty result.\n'
)
