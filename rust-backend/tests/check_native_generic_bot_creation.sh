# Source from the native installation fixture with attachments and its query helper.
bot_dir="$scratch/generic-bots"
mkdir -m 700 "$bot_dir"
bot_realm=$(query -c "SELECT id FROM zulip.zerver_realm WHERE string_id=''")
export ZULIP_NATIVE_BOT_CREATION_CONFIG="$bot_dir/policy.json"
jq --argjson realm "$bot_realm" --arg host "$ZULIP_NATIVE_HOST" '
    {
        bot_domains: {($realm | tostring): $host},
        default_avatar_uri: "/static/images/default-avatar.png",
        system_bot_emails: [],
        gravatar_enabled: false,
        gravatar_realm_overrides: {},
        default_properties: (.zerver_realmuserdefault[0] | del(.id, .realm_id)),
        profile_cache_manifest: "/run/zulip-message-cache.json",
        billing_enabled: false
    }
' rust-backend/sql/first_realm_template.json >"$ZULIP_NATIVE_BOT_CREATION_CONFIG"
chmod 600 "$ZULIP_NATIVE_BOT_CREATION_CONFIG"
COMPOSE_FILE+=:rust-backend/staging/native/compose.bot-creation.yaml
native start

bot_request() {
    local expected=$1 path=$2 status
    shift 2
    status=$(native_test_request "$bot_dir/headers" "$bot_dir/body" \
        --silent --show-error --noproxy '*' --max-time 40 --cacert "$certificate" \
        --resolve "$ZULIP_NATIVE_HOST:$ZULIP_NATIVE_HTTPS_PORT:127.0.0.1" \
        "$@" "$ZULIP_NATIVE_BROWSER_ORIGIN$path")
    if [ "$status" != "$expected" ]; then
        printf 'Expected HTTP %s, received %s for %s\n' "$expected" "$status" "$path" >&2
        return 1
    fi
}

printf '%s' "$(cat "$password")" >"$bot_dir/password"
bot_request 200 /api/v1/fetch_api_key --data-urlencode "username=$owner" --data-urlencode "password@$bot_dir/password"
jq -er --arg owner "$owner" '
    select(.email == $owner and (.api_key | test("^[A-Za-z0-9]{32}$")))
    | "user = \"" + .email + ":" + .api_key + "\""
' "$bot_dir/body" >"$bot_dir/owner-auth"
bot_request 200 /api/v1/register --config "$bot_dir/owner-auth" --data-urlencode 'event_types=["realm_bot"]'
jq -ejr 'select(.last_event_id == -1) | .queue_id | strings' "$bot_dir/body" >"$bot_dir/queue"
bot_request 401 /api/v1/bots --data-urlencode 'full_name=Unauthenticated Bot' --data-urlencode 'short_name=unauthenticated'

bot_request 200 /api/v1/bots --config "$bot_dir/owner-auth" --data-urlencode 'full_name=Native Generic Api Bot' \
    --data-urlencode 'short_name=native-generic-api' --data-urlencode 'default_all_public_streams=true'
grep -iq '^cache-control: .*no-store' "$bot_dir/headers"
bot_api_id=$(jq -er 'select(.default_all_public_streams) | .user_id | numbers' "$bot_dir/body")
bot_key=$(jq -er '.api_key | select(test("^[A-Za-z0-9]{32}$"))' "$bot_dir/body")
bot_avatar=$(jq -er '.avatar_url | select(startswith("/user_avatars/"))' "$bot_dir/body")
printf 'user = "native-generic-api-bot@%s:%s"\n' "$ZULIP_NATIVE_HOST" "$bot_key" >"$bot_dir/bot-auth"
bot_request 200 /api/v1/users/me/alert_words --config "$bot_dir/bot-auth"
bot_request 400 /api/v1/bots --config "$bot_dir/bot-auth" --data-urlencode 'full_name=Forbidden Bot' \
    --data-urlencode 'short_name=forbidden'
jq -e '.msg == "This endpoint does not accept bot requests."' "$bot_dir/body" >/dev/null
bot_request 400 /api/v1/bots --config "$bot_dir/owner-auth" --data-urlencode 'full_name=Other Bot' \
    --data-urlencode 'short_name=native-generic-api'
jq -e '.msg == "Email is already in use."' "$bot_dir/body" >/dev/null
bot_request 400 /api/v1/bots --config "$bot_dir/owner-auth" --data-urlencode 'full_name=Native Generic Api Bot' \
    --data-urlencode 'short_name=different-short-name'
jq -e '.msg == "Name is already in use."' "$bot_dir/body" >/dev/null

bot_cookies=(--cookie "$bot_dir/cookies" --cookie-jar "$bot_dir/cookies")
touch "$bot_dir/cookies"
bot_request 200 /login/ "${bot_cookies[@]}"
bot_login_csrf=$(sed -n 's/.*name="csrfmiddlewaretoken" value="\([A-Za-z0-9]*\)".*/\1/p' "$bot_dir/body")
test "${#bot_login_csrf}" = 64
bot_request 302 /accounts/login/ "${bot_cookies[@]}" --header "Origin: $ZULIP_NATIVE_BROWSER_ORIGIN" \
    --data-urlencode "username=$owner" --data-urlencode "password@$bot_dir/password" \
    --data-urlencode "csrfmiddlewaretoken=$bot_login_csrf"
bot_csrf=$(awk '$6 == "__Host-zulip-csrf" { print $7 }' "$bot_dir/cookies")
test "${#bot_csrf}" = 32
bot_request 200 "$bot_avatar" "${bot_cookies[@]}"
grep -iq '^content-type: image/png' "$bot_dir/headers"
bot_request 200 /json/bots "${bot_cookies[@]}" --header "Origin: $ZULIP_NATIVE_BROWSER_ORIGIN" \
    --header "X-CSRFToken: $bot_csrf" --header 'X-Requested-With: XMLHttpRequest' \
    --form-string 'full_name=Native Generic Web Bot' --form-string 'short_name=native-generic-web' \
    --form-string 'bot_type=1'
grep -iq '^cache-control: .*no-store' "$bot_dir/headers"
bot_browser_id=$(jq -er 'select(.default_all_public_streams == false) | .user_id | numbers' "$bot_dir/body")

for bot_attempt in $(seq 1 30); do
    bot_request 200 /api/v1/events --config "$bot_dir/owner-auth" --get \
        --data-urlencode "queue_id@$bot_dir/queue" --data-urlencode 'last_event_id=-1' --data-urlencode 'dont_block=true'
    if jq -e --argjson api "$bot_api_id" --argjson web "$bot_browser_id" '
        [ .events[] | select(.type == "realm_bot" and .op == "add") | .bot.user_id ] == [$api, $web]
    ' "$bot_dir/body" >/dev/null; then
        break
    fi
    test "$bot_attempt" -lt 30
    sleep 1
done
bot_request 200 /api/v1/events --config "$bot_dir/owner-auth" --request DELETE --data-urlencode "queue_id@$bot_dir/queue"
test "$(query --set=actor="$owner" --set=api="$bot_api_id" --set=web="$bot_browser_id" <<'SQL'
SELECT count(*)=2 AND bool_and(bot.is_bot AND bot.bot_type=1 AND bot.avatar_source='J' AND bot.is_active
    AND EXISTS (SELECT FROM zulip.zerver_realmauditlog AS audit
        WHERE audit.event_type=101 AND audit.modified_user_id=bot.id AND audit.acting_user_id=owner.id)
    AND 2=(SELECT count(*) FROM zulip.zerver_usergroupmembership AS membership
        JOIN zulip.zerver_namedusergroup AS named ON named.usergroup_ptr_id=membership.user_group_id
        WHERE membership.user_profile_id=bot.id AND named.name IN ('role:members','role:fullmembers')))
FROM zulip.zerver_userprofile AS bot
JOIN zulip.zerver_userprofile AS owner ON owner.id=bot.bot_owner_id AND owner.delivery_email=:'actor'
WHERE bot.id IN (:api,:web);
SQL
)" = t
printf 'Native generic bot creation worked over Basic authentication and signed browser sessions.\n'
