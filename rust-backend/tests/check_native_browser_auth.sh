#!/bin/bash
# Use the root organization's disposable owner on the local TLS overlay.
set -Eeuo pipefail

origin=${1:?Pass the HTTPS organization origin}
certificate=${2:?Pass the trusted server certificate or CA bundle}
owner=${3:?Pass the disposable owner email}
password_file=${4:?Pass the disposable password file}
message_fixture=${5:-}
messaging_mode=${6:-read}
image_fixture=${7:-}
stored_thumbnail=${8:-}
if [[ $messaging_mode != read && $messaging_mode != events && ($messaging_mode != send || -z $message_fixture) ]]; then
    echo "Expected read mode, events mode, or send mode with a disposable messaging fixture" >&2
    exit 1
fi
if [[ ! $origin =~ ^https://([a-z0-9.-]+)(:([0-9]+))?$ ]]; then
    echo "Expected a canonical HTTPS origin" >&2
    exit 1
fi
host=${BASH_REMATCH[1]}
port=${BASH_REMATCH[3]:-443}
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
trap 'printf "Browser authentication check failed at line %s\n" "$LINENO" >&2' ERR
touch "$scratch/cookies"

request() {
    curl --silent --show-error --max-time 60 --noproxy '*' \
        --cacert "$certificate" --resolve "$host:$port:127.0.0.1" \
        --output "$scratch/body" --dump-header "$scratch/headers" \
        --cookie "$scratch/cookies" --cookie-jar "$scratch/cookies" \
        --write-out '%{http_code}' "$@"
}

form_token() {
    sed -n 's/.*name="csrfmiddlewaretoken" value="\([A-Za-z0-9]*\)".*/\1/p' "$scratch/body"
}

expect_status() {
    if [ "$1" != "$2" ]; then
        printf 'Expected HTTP %s, received %s\n' "$2" "$1" >&2
        return 1
    fi
}

submit_login() {
    request --header "Origin: $1" --data-urlencode "username=$2" \
        --data-urlencode "csrfmiddlewaretoken=$token" --data-urlencode 'password@-' \
        "$origin/accounts/login/"
}

expect_status "$(request "$origin/api/v1/server_settings")" 200
jq -e --arg origin "$origin" '
    .result == "success" and .realm_url == $origin and .realm_uri == $origin
    and (.realm_name | type == "string" and length > 0)
    and (.zulip_version | test("^[0-9]+\\.[0-9]+")) and (.zulip_feature_level | type == "number" and . > 0)
    and .authentication_methods.password and .authentication_methods.email
    and .email_auth_enabled and .require_email_format_usernames and (.is_incompatible | not)
' "$scratch/body" >/dev/null
expect_status "$(request --user-agent ZulipInvalid "$origin/api/v1/server_settings")" 200
jq -e '.is_incompatible' "$scratch/body" >/dev/null
expect_status "$(request --head "$origin/api/v1/server_settings")" 200
expect_status "$(request -H 'Host: unrelated.example.test' "$origin/api/v1/server_settings")" 400
expect_status "$(request --data-urlencode request=invalid "$origin/api/v1/server_settings")" 405

expect_status "$(request "$origin/")" 302
grep -qi '^location: /login/' "$scratch/headers"
expect_status "$(request "$origin/login/")" 200
grep -qi '^set-cookie: __Host-zulip-csrf=.*httponly.*path=/.*samesite=lax.*secure' "$scratch/headers"
token=$(form_token)
test "${#token}" = 64
anonymous_csrf=$(awk '$6 == "__Host-zulip-csrf" { print $7 }' "$scratch/cookies")
if [ -n "$stored_thumbnail" ]; then
    expect_status "$(request "$origin$stored_thumbnail")" 401
fi

expect_status "$(printf '%s' "$(cat "$password_file")" | submit_login https://untrusted.invalid "$owner")" 403
expect_status "$(printf '%s' "$(cat "$password_file")" \
    | request --header "Origin: $origin" --data-urlencode "username=$owner" \
        --data-urlencode "csrfmiddlewaretoken=$token" --data-urlencode 'password@-' \
        --data-urlencode 'next=https://untrusted.invalid/' "$origin/accounts/login/")" 400
expect_status "$(printf '%s' 'incorrect disposable password' | submit_login "$origin" "$owner")" 401
grep -Fq 'Your email or password is incorrect.' "$scratch/body"
expect_status "$(printf '%s' 'incorrect disposable password' \
    | submit_login "$origin" "unknown-${scratch##*.}@example.invalid")" 401
grep -Fq 'Your email or password is incorrect.' "$scratch/body"
if grep -qi '^set-cookie: __Host-zulip-session=' "$scratch/headers"; then
    echo "Unexpected session cookie on failed sign-in" >&2
    exit 1
fi

expect_status "$(printf '%s' "$(cat "$password_file")" | submit_login "$origin" "$owner")" 302
grep -qi '^location: /' "$scratch/headers"
grep -qi '^set-cookie: __Host-zulip-session=.*httponly.*path=/.*samesite=lax.*secure' "$scratch/headers"
authenticated_csrf=$(awk '$6 == "__Host-zulip-csrf" { print $7 }' "$scratch/cookies")
web_write=(--header "Origin: $origin" --header "X-CSRFToken: $authenticated_csrf")
test "${#anonymous_csrf}" = 32
test "${#authenticated_csrf}" = 32
test "$anonymous_csrf" != "$authenticated_csrf"
cp "$scratch/cookies" "$scratch/before-logout"
home_status=$(request "$origin/")
if [ "$home_status" = 302 ]; then
    grep -qi '^location: /messages/' "$scratch/headers"
    expect_status "$(request "$origin/messages/")" 200
    grep -qi '^cache-control: .*no-store' "$scratch/headers"
    grep -qi "^content-security-policy: default-src 'none'; script-src 'self'" "$scratch/headers"
    grep -Fq '<script type="module" src="/native-messages.js">' "$scratch/body"
    cp "$scratch/body" "$scratch/home"
    expect_status "$(request "$origin/json/direct-message-recipients")" 200
    grep -qi '^cache-control: .*no-store' "$scratch/headers"
    jq -e '
        .result == "success" and (.recipients | type == "array" and length <= 30) and
        (.recipients | all(keys == ["full_name", "id"]))
    ' "$scratch/body" >/dev/null
    expect_status "$(request "$origin/json/direct-message-recipients?query=%00")" 400
    expect_status "$(request "$origin/native-messages.js")" 200
    grep -qi '^content-type: text/javascript' "$scratch/headers"
    expect_status "$(request "$origin/native-messages.css")" 200
    grep -qi '^content-type: text/css' "$scratch/headers"
    cp "$scratch/home" "$scratch/body"
else
    expect_status "$home_status" 200
    grep -Fq '<h1>Signed in</h1>' "$scratch/body"
fi
token=$(form_token)
test "${#token}" = 64
expect_status "$(request --header 'X-Requested-With: XMLHttpRequest' "$origin/json/users/me/alert_words")" 200
jq -e '.result == "success" and (.alert_words | type == "array")' "$scratch/body" >/dev/null
alert_words=$(jq -c '.alert_words' "$scratch/body")
if [ -n "$stored_thumbnail" ]; then
    expect_status "$(request "$origin$stored_thumbnail")" 200
    grep -qi '^content-type: image/webp' "$scratch/headers"
    grep -qi '^cache-control: private, no-store' "$scratch/headers"
    cmp "$image_fixture" "$scratch/body"
    expect_status "$(request --head "$origin$stored_thumbnail")" 200
    [[ "${stored_thumbnail##*/}" =~ ^([0-9]+)x([0-9]+)(-anim)?\.([a-z]+)$ ]]
    fallback="${BASH_REMATCH[1]}x$((10#${BASH_REMATCH[2]} + 1))${BASH_REMATCH[3]}.${BASH_REMATCH[4]}"
    expect_status "$(request "$origin${stored_thumbnail%/*}/$fallback")" 200
    cmp "$image_fixture" "$scratch/body"
    echo 'Native HTTPS served the stored thumbnail and chose it for an unsupported size.'

fi
if [ -n "$message_fixture" ]; then
    bash "$(dirname -- "$0")/check_native_messaging_read.sh" \
        "$origin" "$certificate" "$scratch/cookies" "$message_fixture" "${messaging_mode/events/read}"
fi
if [ "$messaging_mode" = send ]; then
    channel=$(jq -er '.channel | numbers' "$message_fixture")
    topic="Native send check ${scratch##*.}"
    content="Browser message ${scratch##*.}"
    form=(--data-urlencode type=channel --data-urlencode "to=$channel"
        --data-urlencode "topic=$topic" --data-urlencode "content=$content")
    expect_status "$(request --header 'X-Requested-With: XMLHttpRequest' \
        --header "Origin: $origin" "${form[@]}" "$origin/json/messages")" 403
    expect_status "$(request --header 'X-Requested-With: XMLHttpRequest' \
        --header "Origin: $origin" --header "X-CSRFToken: $authenticated_csrf" \
        "${form[@]}" "$origin/json/messages")" 200
    sent=$(jq -er --arg origin "$origin/" '
        select(.result == "success" and (.message_url | startswith($origin))) | .id | numbers
    ' "$scratch/body")
    expect_status "$(request --header 'X-Requested-With: XMLHttpRequest' \
        "$origin/json/messages/$sent?apply_markdown=false")" 200
    jq -e --arg content "$content" --arg topic "$topic" --argjson sent "$sent" '
        .message.id == $sent and .message.content == $content and .message.subject == $topic
    ' "$scratch/body" >/dev/null
    printf 'Native HTTPS session sent and read message %s.\n' "$sent"
    channel_sent=$sent

    expect_status "$(printf '%s' "$(cat "$password_file")" \
        | request --data-urlencode "username=$owner" --data-urlencode 'password@-' \
            --data-urlencode client=NativeMessageCheck "$origin/api/v1/fetch_api_key")" 200
    own_id=$(jq -er '.user_id | numbers' "$scratch/body")
    jq -er --arg owner "$owner" '
        select(.email == $owner and (.api_key | test("^[A-Za-z0-9]{32}$")))
        | "user = \"" + .email + ":" + .api_key + "\""
    ' "$scratch/body" >"$scratch/api-auth"
    direct="API message ${scratch##*.}"
    direct_form=(--data-urlencode type=direct --data-urlencode "to=[$own_id]"
        --data-urlencode "content=$direct")
    expect_status "$(request "${direct_form[@]}" "$origin/api/v1/messages")" 401
    expect_status "$(request --config "$scratch/api-auth" "${direct_form[@]}" "$origin/api/v1/messages")" 200
    sent=$(jq -er 'select(.result == "success") | .id | numbers' "$scratch/body")
    expect_status "$(request --config "$scratch/api-auth" \
        "$origin/api/v1/messages/$sent?apply_markdown=false")" 200
    jq -e --arg content "$direct" --argjson sent "$sent" '
        .message.id == $sent and .message.type == "private" and .message.content == $content
    ' "$scratch/body" >/dev/null
    printf 'Native HTTPS API sent and read direct message %s.\n' "$sent"

    for narrow in '[{"operator":"is","operand":"dm"}]' "[{\"operator\":\"dm\",\"operand\":[$own_id]}]"; do
        expect_status "$(request --get --data-urlencode "narrow=$narrow" \
            --data-urlencode anchor=newest --data-urlencode num_before=40 --data-urlencode num_after=0 \
            "$origin/json/messages")" 200
        jq -e --argjson sent "$sent" '
            (.messages | any(.id == $sent)) and (.messages | all(.type == "private"))
        ' "$scratch/body" >/dev/null
    done
    expect_status "$(request --get --data-urlencode 'narrow=[{"operator":"is","operand":"private"}]' \
        --data-urlencode "message_ids=[$channel_sent,$sent]" "$origin/json/messages")" 200
    jq -e --argjson sent "$sent" '[.messages[].id] == [$sent]' "$scratch/body" >/dev/null

    if [ "$home_status" = 302 ] && grep -Fq 'data-message-edits="true"' "$scratch/home"; then
        edited="Edited native direct message ${scratch##*.}"
        patch=(--request PATCH --header "Origin: $origin" --header 'X-Requested-With: XMLHttpRequest'
            --data-urlencode "content=$edited")
        expect_status "$(request "${patch[@]}" "$origin/json/messages/$sent")" 403
        expect_status "$(request "${patch[@]}" --header "X-CSRFToken: $authenticated_csrf" \
            "$origin/json/messages/$sent")" 200
        jq -e '.result == "success"' "$scratch/body" >/dev/null
        expect_status "$(request "${patch[@]}" --header "X-CSRFToken: $authenticated_csrf" \
            --data-urlencode "prev_content_sha256=$(printf '0%.0s' {1..64})" \
            "$origin/json/messages/$sent")" 400
        jq -e '.code == "EXPECTATION_MISMATCH" and .field_name == "prev_content_sha256"' \
            "$scratch/body" >/dev/null
        expect_status "$(request "$origin/json/messages/$sent?apply_markdown=false")" 200
        jq -e --arg edited "$edited" '
            .message.content == $edited and (.message.last_edit_timestamp | type == "number")
        ' "$scratch/body" >/dev/null
        echo 'Native HTTPS edited a direct message and rejected a missing CSRF token and stale hash.'
    fi
    if [ "$home_status" = 302 ] && grep -Fq 'data-message-deletes="true"' "$scratch/home"; then
        expect_status "$(request "${web_write[@]}" \
            --data-urlencode 'event_types=["message","delete_message"]' \
            --data-urlencode 'fetch_event_types=[]' "$origin/json/register")" 200
        deletion_queue=$(jq -er '.queue_id | strings' "$scratch/body")
        remove=(--request DELETE --header "Origin: $origin" --header 'X-Requested-With: XMLHttpRequest')
        expect_status "$(request "${remove[@]}" "$origin/json/messages/$sent")" 403
        expect_status "$(request "${remove[@]}" --header "X-CSRFToken: $authenticated_csrf" \
            "$origin/json/messages/$sent")" 200
        jq -e '.result == "success"' "$scratch/body" >/dev/null
        expect_status "$(request --get --data-urlencode "queue_id=$deletion_queue" \
            --data-urlencode last_event_id=-1 "$origin/json/events")" 200
        jq -e --argjson sent "$sent" '
            .events | any(.type == "delete_message" and .message_ids == [$sent])
        ' "$scratch/body" >/dev/null
        expect_status "$(request "${web_write[@]}" --request DELETE \
            --data-urlencode "queue_id=$deletion_queue" "$origin/json/events")" 200
        expect_status "$(request "$origin/json/messages/$sent?apply_markdown=false")" 400
        echo 'Native HTTPS rejected a missing CSRF token, deleted a direct message, and delivered its event.'
    fi

    private=$(jq -er '.private_channel | numbers' "$message_fixture")
    private_status=$(request --config "$scratch/api-auth" --data-urlencode type=channel \
        --data-urlencode "to=$private" --data-urlencode "topic=$topic" \
        --data-urlencode "content=Forbidden send ${scratch##*.}" "$origin/api/v1/messages")
    case "$private_status" in
        400 | 403 | 404 | 501) ;;
        *)
            printf 'Expected the private channel send to be rejected, received HTTP %s\n' "$private_status" >&2
            exit 1
            ;;
    esac
fi

if [ "$messaging_mode" = events ]; then
    expect_status "$(request --header "Origin: $origin" --data-urlencode 'alert_words=["Browser Rust alert"]' \
        "$origin/json/users/me/alert_words")" 403
    expect_status "$(request "${web_write[@]}" --data-urlencode 'alert_words=["Browser Rust alert"]' \
        "$origin/json/users/me/alert_words")" 200
    expect_status "$(request "${web_write[@]}" --request DELETE --data-urlencode 'alert_words=["Browser Rust alert"]' \
        "$origin/json/users/me/alert_words")" 200
    expect_status "$(request "$origin/json/users/me")" 200
    jq -e --arg email "$owner" '.delivery_email == $email and .is_owner' "$scratch/body" >/dev/null
    status_user=$(jq -er '.user_id | numbers' "$scratch/body")
    expect_status "$(request --header "Origin: $origin" --data-urlencode 'status_text=Browser Rust status' \
        "$origin/json/users/me/status")" 403
    expect_status "$(request "${web_write[@]}" --data-urlencode 'status_text=Browser Rust status' \
        "$origin/json/users/me/status")" 200
    expect_status "$(request "$origin/json/users/$status_user/status")" 200
    jq -e '.status == {status_text: "Browser Rust status"}' "$scratch/body" >/dev/null
    expect_status "$(request "${web_write[@]}" --data-urlencode status_text= \
        "$origin/json/users/me/status")" 200
    expect_status "$(request "$origin/json/user_groups")" 200
    jq -e 'any(.user_groups[]; .is_system_group)' "$scratch/body" >/dev/null
    expect_status "$(request "$origin/json/channel_folders?include_archived=true")" 200
    jq -e '.channel_folders | type == "array"' "$scratch/body" >/dev/null
    expect_status "$(request "$origin/json/users/me/subscriptions")" 200
    jq -e 'any(.subscriptions[]; .name == "general")' "$scratch/body" >/dev/null

    expect_status "$(request --header "Origin: $origin" --data-urlencode status=idle \
        "$origin/json/users/me/presence")" 403
    expect_status "$(request "${web_write[@]}" --data-urlencode status=idle \
        --data-urlencode ping_only=true --data-urlencode new_user_input=true \
        "$origin/json/users/me/presence")" 200
    jq -e '.result == "success" and (has("presences") | not)' "$scratch/body" >/dev/null

    register=(--data-urlencode 'event_types=["message","heartbeat"]'
        --data-urlencode 'fetch_event_types=["message","alert_words"]')
    expect_status "$(request --header 'X-Requested-With: XMLHttpRequest' \
        --header "Origin: $origin" "${register[@]}" "$origin/json/register")" 403
    expect_status "$(request "${web_write[@]}" --data-urlencode 'event_types=["message","heartbeat"]' \
        --data-urlencode 'fetch_event_types=["realm_presence_disabled_at_server"]' "$origin/json/register")" 501

    step=intro_inbox_view_modal
    expect_status "$(request "${web_write[@]}" \
        --data-urlencode 'fetch_event_types=["realm_emoji","realm_bot","realm_billing","onboarding_steps"]' \
        "$origin/json/register")" 200
    onboarding_queue=$(jq -er --arg step "$step" '
        select(.realm_emoji == {} and (.realm_bots | type == "array")
            and .realm_billing.has_pending_sponsorship_request == false
            and (.navigation_tour_video_url | startswith("https://"))
            and any(.onboarding_steps[]; .name == $step and .type == "one_time_notice"))
        | .queue_id | strings
    ' "$scratch/body")
    expect_status "$(request --header "Origin: $origin" --data-urlencode "onboarding_step=$step" \
        "$origin/json/users/me/onboarding_steps")" 403
    expect_status "$(request "${web_write[@]}" --data-urlencode "onboarding_step=$step" \
        "$origin/json/users/me/onboarding_steps")" 200
    expect_status "$(request --get --data-urlencode "queue_id=$onboarding_queue" \
        --data-urlencode last_event_id=-1 "$origin/json/events")" 200
    jq -e --arg step "$step" '
        .events[0] | .type == "onboarding_steps" and .id == 0
        and (.onboarding_steps | length > 0) and all(.onboarding_steps[]; .name != $step)
    ' "$scratch/body" >/dev/null
    expect_status "$(request "${web_write[@]}" --request DELETE \
        --data-urlencode "queue_id=$onboarding_queue" "$origin/json/events")" 200

    expect_status "$(request "${web_write[@]}" "${register[@]}" "$origin/json/register")" 200
    grep -qi '^cache-control: .*no-store' "$scratch/headers"
    queue=$(jq -er --argjson words "$alert_words" '
        select(.last_event_id == -1 and .idle_queue_timeout_secs > 0
               and (.max_message_id | type == "number") and .alert_words == $words)
        | .queue_id | strings
    ' "$scratch/body")

    content="Native browser event ${scratch##*.}"
    expect_status "$(request "${web_write[@]}" --data-urlencode type=channel \
        --data-urlencode to=general --data-urlencode 'topic=Browser event check' \
        --data-urlencode "content=$content" "$origin/json/messages")" 200
    sent=$(jq -er '.id | numbers' "$scratch/body")
    expect_status "$(request --get --data-urlencode "queue_id=$queue" \
        --data-urlencode last_event_id=-1 --data-urlencode client_gravatar=true \
        --data-urlencode slim_presence=true "$origin/json/events")" 200
    jq -e --arg content "$content" --argjson sent "$sent" '
        .events[0].id == 0 and .events[0].type == "message"
        and .events[0].message.id == $sent and .events[0].message.content == $content
    ' "$scratch/body" >/dev/null
    actor=$(jq -er '.events[0].message.sender_id | numbers' "$scratch/body")
    channel=$(jq -er '.events[0].message.stream_id | numbers' "$scratch/body")

    if [ -n "$image_fixture" ]; then
        icon_path="$origin/json/streams/$channel/icon"
        icon_form=(--form "file=@$image_fixture;type=image/png")
        expect_status "$(request --header "Origin: $origin" "${icon_form[@]}" "$icon_path")" 403
        expect_status "$(request "${web_write[@]}" "${icon_form[@]}" "$icon_path")" 200
        icon=$(jq -er --arg channel "$channel" '
            .icon_url | select(startswith("/json/streams/" + $channel + "/icon?v="))
        ' "$scratch/body")
        expect_status "$(request "$origin$icon")" 200
        grep -qi '^content-type: image/png' "$scratch/headers"
        expect_status "$(request "${web_write[@]}" --request DELETE "$icon_path")" 200
        expect_status "$(request "$origin$icon")" 404

        expect_status "$(request "${web_write[@]}" \
            --form "file=@$image_fixture;filename=native-browser-thumbnail.png;type=image/png" \
            "$origin/json/user_uploads")" 200
        image_path=$(jq -er '.url | select(startswith("/user_uploads/"))' "$scratch/body")
        expect_status "$(request "$origin/json/thumbnail/status/${image_path#/user_uploads/}")" 200
        jq -e '.has_thumbnail | type == "boolean"' "$scratch/body" >/dev/null
        expect_status "$(request "$origin/json/attachments")" 200
        attachment=$(jq -er --arg path "${image_path#/user_uploads/}" '
            .attachments[] | select(.path_id == $path) | .id | numbers
        ' "$scratch/body")
        expect_status "$(request "${web_write[@]}" --request DELETE "$origin/json/attachments/$attachment")" 200
    fi

    expect_status "$(request "${web_write[@]}" --data-urlencode 'fetch_event_types=[]' \
        "$origin/json/register")" 200
    interaction_queue=$(jq -er '.queue_id | strings' "$scratch/body")
    interaction_events=(--get --data-urlencode "queue_id=$interaction_queue")
    reaction="$origin/json/messages/$sent/reactions"
    expect_status "$(request --header "Origin: $origin" --data-urlencode emoji_name=smile "$reaction")" 403
    expect_status "$(request "${web_write[@]}" --data-urlencode emoji_name=smile "$reaction")" 200
    expect_status "$(request "${interaction_events[@]}" --data-urlencode last_event_id=-1 "$origin/json/events")" 200
    jq -e --argjson sent "$sent" '
        .events[0] | .id == 0 and .type == "reaction" and .op == "add" and .message_id == $sent
    ' "$scratch/body" >/dev/null
    expect_status "$(request "${web_write[@]}" --request DELETE --data-urlencode emoji_name=smile "$reaction")" 200
    expect_status "$(request "${interaction_events[@]}" --data-urlencode last_event_id=0 "$origin/json/events")" 200
    jq -e --argjson sent "$sent" '
        .events[0] | .id == 1 and .type == "reaction" and .op == "remove" and .message_id == $sent
    ' "$scratch/body" >/dev/null
    expect_status "$(request "${web_write[@]}" --data-urlencode "message_id=$sent" \
        --data-urlencode msg_type=fixture --data-urlencode 'content={}' "$origin/json/submessage")" 200
    expect_status "$(request "${interaction_events[@]}" --data-urlencode last_event_id=1 "$origin/json/events")" 200
    jq -e --argjson sent "$sent" '
        .events[0] | .id == 2 and .type == "submessage" and .msg_type == "fixture"
        and .content == "{}" and .message_id == $sent
    ' "$scratch/body" >/dev/null
    expect_status "$(request "${web_write[@]}" --request DELETE \
        --data-urlencode "queue_id=$interaction_queue" "$origin/json/events")" 200

    for op in add remove; do
        expect_status "$(request "${web_write[@]}" --data-urlencode flag=starred \
            --data-urlencode "op=$op" --data-urlencode "messages=[$sent]" "$origin/json/messages/flags")" 200
        jq -e --argjson message "$sent" '.result == "success" and .messages == [$message]' \
            "$scratch/body" >/dev/null
    done
    for policy in 3 0; do
        expect_status "$(request "${web_write[@]}" --data-urlencode "stream_id=$channel" \
            --data-urlencode "visibility_policy=$policy" --data-urlencode 'topic=Browser event check' \
            "$origin/json/user_topics")" 200
        jq -e '.result == "success"' "$scratch/body" >/dev/null
    done

    expect_status "$(request "${web_write[@]}" --data-urlencode 'event_types=["typing"]' \
        --data-urlencode 'fetch_event_types=[]' "$origin/json/register")" 200
    typing_queue=$(jq -er '.queue_id | strings' "$scratch/body")
    typing=(--data-urlencode op=start --data-urlencode "to=[$actor]")
    expect_status "$(request --header 'X-Requested-With: XMLHttpRequest' \
        --header "Origin: $origin" "${typing[@]}" "$origin/json/typing")" 403
    expect_status "$(request "${web_write[@]}" "${typing[@]}" "$origin/json/typing")" 200
    expect_status "$(request --get --data-urlencode "queue_id=$typing_queue" \
        --data-urlencode last_event_id=-1 "$origin/json/events")" 200
    jq -e --argjson actor "$actor" '
        .events[0] | .id == 0 and .type == "typing" and .op == "start"
        and .message_type == "direct" and .sender.user_id == $actor
    ' "$scratch/body" >/dev/null
    expect_status "$(request "${web_write[@]}" --request DELETE \
        --data-urlencode "queue_id=$typing_queue" "$origin/json/events")" 200

    expect_status "$(request --get --data-urlencode 'stream=General' "$origin/json/get_stream_id")" 200
    jq -e --argjson channel "$channel" '.stream_id == $channel' "$scratch/body" >/dev/null
    for channel_name in 'native private fixture' 'native unknown fixture'; do
        expect_status "$(request --get --data-urlencode "stream=$channel_name" "$origin/json/get_stream_id")" 400
        jq -e '.code == "BAD_REQUEST" and (has("stream_id") | not)' "$scratch/body" >/dev/null
    done

    expect_status "$(request "$origin/json/export/realm/consents")" 200
    jq -e --argjson actor "$actor" '
        any(.export_consents[]; .user_id == $actor and (.consented | type == "boolean"))
    ' "$scratch/body" >/dev/null

    snippet_registration=(--data-urlencode 'event_types=["saved_snippets"]'
        --data-urlencode 'fetch_event_types=["saved_snippets"]')
    expect_status "$(request "${web_write[@]}" "${snippet_registration[@]}" "$origin/json/register")" 200
    snippet_queue=$(jq -er 'select(.saved_snippets | type == "array") | .queue_id | strings' "$scratch/body")
    title="Native snippet ${scratch##*.}"
    expect_status "$(request "${web_write[@]}" --data-urlencode "title=$title" \
        --data-urlencode 'content=Original snippet' "$origin/json/saved_snippets")" 200
    snippet=$(jq -er '.saved_snippet_id | numbers' "$scratch/body")
    snippet_events=(--get --data-urlencode "queue_id=$snippet_queue")
    expect_status "$(request "${snippet_events[@]}" --data-urlencode last_event_id=-1 "$origin/json/events")" 200
    jq -e --arg title "$title" --argjson snippet "$snippet" '
        .events[0] | .id == 0 and .type == "saved_snippets" and .op == "add"
        and .saved_snippet.id == $snippet and .saved_snippet.title == $title
        and .saved_snippet.content == "Original snippet"
    ' "$scratch/body" >/dev/null
    expect_status "$(request "${web_write[@]}" "${snippet_registration[@]}" "$origin/json/register")" 200
    snapshot_queue=$(jq -er --argjson snippet "$snippet" '
        select(any(.saved_snippets[]; .id == $snippet and .content == "Original snippet"))
        | .queue_id | strings
    ' "$scratch/body")
    expect_status "$(request "${web_write[@]}" --request PATCH --data-urlencode 'content=Updated snippet' \
        "$origin/json/saved_snippets/$snippet")" 200
    expect_status "$(request "${snippet_events[@]}" --data-urlencode last_event_id=0 "$origin/json/events")" 200
    jq -e --argjson snippet "$snippet" '
        .events[0] | .id == 1 and .type == "saved_snippets" and .op == "update"
        and .saved_snippet.id == $snippet and .saved_snippet.content == "Updated snippet"
    ' "$scratch/body" >/dev/null
    expect_status "$(request "${web_write[@]}" --request DELETE "$origin/json/saved_snippets/$snippet")" 200
    expect_status "$(request "${snippet_events[@]}" --data-urlencode last_event_id=1 "$origin/json/events")" 200
    jq -e --argjson snippet "$snippet" '
        .events[0] == {id: 2, type: "saved_snippets", op: "remove", saved_snippet_id: $snippet}
    ' "$scratch/body" >/dev/null
    expect_status "$(request "$origin/json/saved_snippets")" 200
    jq -e --argjson snippet "$snippet" 'all(.saved_snippets[]; .id != $snippet)' "$scratch/body" >/dev/null
    for queue_to_delete in "$snippet_queue" "$snapshot_queue"; do
        expect_status "$(request "${web_write[@]}" --request DELETE \
            --data-urlencode "queue_id=$queue_to_delete" "$origin/json/events")" 200
    done

    view_registration=(--data-urlencode 'event_types=["navigation_view"]'
        --data-urlencode 'fetch_event_types=["navigation_views"]')
    expect_status "$(request "${web_write[@]}" "${view_registration[@]}" "$origin/json/register")" 200
    view_queue=$(jq -er 'select(.navigation_views | type == "array") | .queue_id | strings' "$scratch/body")
    fragment=narrow/is/read
    detail="$origin/json/navigation_views/narrow%2Fis%2Fread"
    expect_status "$(request "${web_write[@]}" --data-urlencode "fragment=$fragment" \
        --data-urlencode is_pinned=true --data-urlencode 'name=Read messages' "$origin/json/navigation_views")" 200
    view_events=(--get --data-urlencode "queue_id=$view_queue")
    expect_status "$(request "${view_events[@]}" --data-urlencode last_event_id=-1 "$origin/json/events")" 200
    jq -e --arg fragment "$fragment" '
        .events[0] == {
            id: 0, type: "navigation_view", op: "add",
            navigation_view: {fragment: $fragment, name: "Read messages", is_pinned: true}
        }
    ' "$scratch/body" >/dev/null
    expect_status "$(request "${web_write[@]}" "${view_registration[@]}" "$origin/json/register")" 200
    view_snapshot_queue=$(jq -er --arg fragment "$fragment" '
        select(any(.navigation_views[]; .fragment == $fragment and .name == "Read messages"))
        | .queue_id | strings
    ' "$scratch/body")
    expect_status "$(request "${web_write[@]}" --request PATCH --data-urlencode is_pinned=false "$detail")" 200
    expect_status "$(request "${view_events[@]}" --data-urlencode last_event_id=0 "$origin/json/events")" 200
    jq -e --arg fragment "$fragment" '
        .events[0] == {id: 1, type: "navigation_view", op: "update", fragment: $fragment, data: {is_pinned: false}}
    ' "$scratch/body" >/dev/null
    expect_status "$(request "${web_write[@]}" --request DELETE "$detail")" 200
    expect_status "$(request "${view_events[@]}" --data-urlencode last_event_id=1 "$origin/json/events")" 200
    jq -e --arg fragment "$fragment" '
        .events[0] == {id: 2, type: "navigation_view", op: "remove", fragment: $fragment}
    ' "$scratch/body" >/dev/null
    for queue_to_delete in "$view_queue" "$view_snapshot_queue"; do
        expect_status "$(request "${web_write[@]}" --request DELETE \
            --data-urlencode "queue_id=$queue_to_delete" "$origin/json/events")" 200
    done

    expect_status "$(request --request DELETE --header "Origin: $origin" \
        --data-urlencode "queue_id=$queue" "$origin/json/events")" 403
    expect_status "$(request "${web_write[@]}" --request DELETE \
        --data-urlencode "queue_id=$queue" "$origin/json/events")" 200
    expect_status "$(request --get --data-urlencode "queue_id=$queue" \
        --data-urlencode last_event_id=0 --data-urlencode dont_block=true "$origin/json/events")" 400
    jq -e '.code == "BAD_EVENT_QUEUE_ID"' "$scratch/body" >/dev/null

    expect_status "$(request "${web_write[@]}" "${register[@]}" "$origin/json/register")" 200
    queue=$(jq -er --argjson sent "$sent" 'select(.max_message_id == $sent) | .queue_id | strings' "$scratch/body")
    echo 'Native browser sessions received message, typing, saved snippet, and navigation view events and read the updated snapshots.'
fi

expect_status "$(request --header "Origin: $origin" --data-urlencode csrfmiddlewaretoken=invalid \
    "$origin/accounts/logout/")" 403
expect_status "$(request --header "Origin: $origin" --data-urlencode "csrfmiddlewaretoken=$token" \
    "$origin/accounts/logout/")" 302
grep -qi '^set-cookie: __Host-zulip-session=.*max-age=0.*secure' "$scratch/headers"
cp "$scratch/before-logout" "$scratch/cookies"
expect_status "$(request "$origin/")" 302
grep -qi '^location: /login/' "$scratch/headers"
if [ "$home_status" = 302 ]; then
    expect_status "$(request "$origin/json/direct-message-recipients")" 401
fi
if [ "$messaging_mode" = events ]; then
    expect_status "$(request --header 'X-Requested-With: XMLHttpRequest' --get \
        --data-urlencode "queue_id=$queue" --data-urlencode last_event_id=-1 \
        --data-urlencode dont_block=true "$origin/json/events")" 401
fi

echo "Native HTTPS sign-in, session-authenticated API access, CSRF checks and session revocation passed."
