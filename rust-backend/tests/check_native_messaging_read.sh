#!/bin/bash
# Called with a live session from check_native_browser_auth.sh in a disposable fixture.
set -Eeuo pipefail

origin=${1:?Pass the HTTPS organization origin}
certificate=${2:?Pass the trusted server certificate or CA bundle}
cookie_file=${3:?Pass the disposable browser cookie jar}
fixture=${4:?Pass the JSON from seed_native_messaging_read.sql}
messaging_mode=${5:-read}
if [[ ! $origin =~ ^https://([a-z0-9.-]+)(:([0-9]+))?$ ]]; then
    echo "Expected a canonical HTTPS origin" >&2
    exit 1
fi
host=${BASH_REMATCH[1]}
port=${BASH_REMATCH[3]:-443}
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
trap 'printf "Messaging read check failed at line %s\n" "$LINENO" >&2' ERR

channel=$(jq -er '.channel | numbers' "$fixture")
visible=$(jq -er '.visible_message | numbers' "$fixture")
hidden=$(jq -er '.private_message | numbers' "$fixture")

request() {
    local path=$1
    shift
    curl --silent --show-error --max-time 12 --noproxy '*' \
        --cacert "$certificate" --resolve "$host:$port:127.0.0.1" \
        --header 'X-Requested-With: XMLHttpRequest' --cookie "$cookie_file" \
        --output "$scratch/body" --dump-header "$scratch/headers" \
        --write-out '%{http_code}' "$@" "$origin$path"
}

expect_status() {
    if [ "$1" != "$2" ]; then
        printf 'Expected HTTP %s, received %s\n' "$2" "$1" >&2
        return 1
    fi
}

expect_status "$(request '/json/streams?include_default=true')" 200
jq -e --argjson channel "$channel" '
    .result == "success"
    and any(.streams[]; .stream_id == $channel and .name == "general" and .is_default)
    and all(.streams[]; .name != "native private fixture")
' "$scratch/body" >/dev/null

expect_status "$(request "/json/streams/$channel")" 200
jq -e --argjson channel "$channel" '.stream.stream_id == $channel and .stream.name == "general"' "$scratch/body" >/dev/null

expect_status "$(request "/json/users/me/$channel/topics")" 200
jq -e --argjson message "$visible" '
    any(.topics[]; .name == "Native read topic" and .max_id == $message)
    and all(.topics[]; .name != "Native private topic")
' "$scratch/body" >/dev/null

expect_status "$(request /json/messages --get --data-urlencode "message_ids=[$visible,$hidden]")" 200
jq -e --argjson message "$visible" '
    [.messages[].id] == [$message] and .messages[0].content == "<p>Native visible message</p>"
' "$scratch/body" >/dev/null

expect_status "$(request /json/messages --get --data-urlencode 'anchor=newest' \
    --data-urlencode 'num_before=4' --data-urlencode 'num_after=0' \
    --data-urlencode "narrow=[{\"operator\":\"channel\",\"operand\":$channel},{\"operator\":\"topic\",\"operand\":\"Native read topic\"}]")" 200
jq -e --argjson message "$visible" '[.messages[].id] == [$message]' "$scratch/body" >/dev/null

expect_status "$(request "/json/messages/$visible?apply_markdown=false")" 200
jq -e --argjson message "$visible" '
    .message.id == $message and .message.content == "Native visible message"
    and (.message.avatar_url | startswith("/static/images/default-avatar.png?"))
' "$scratch/body" >/dev/null
avatar=$(jq -er .message.avatar_url "$scratch/body")
expect_status "$(request "$avatar")" 200
grep -qi '^content-type: image/png' "$scratch/headers"

expect_status "$(request "/json/messages/$hidden")" 400
if grep -q 'Native private message' "$scratch/body"; then
    echo "The inaccessible message appeared in the response" >&2
    exit 1
fi
if [ "$messaging_mode" = read ]; then
    expect_status "$(request /json/messages --request POST)" 403
fi
echo "Native HTTPS reads preserved channel and message visibility and served the default avatar."
