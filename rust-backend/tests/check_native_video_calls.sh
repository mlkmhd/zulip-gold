#!/bin/bash
# Test configured video providers through the native HTTPS gateway.
set -Eeuo pipefail
umask 077

source "$(dirname -- "${BASH_SOURCE[0]}")/native_http_requests.sh"

origin=${1:?Pass the HTTPS organization origin}
certificate=${2:?Pass the trusted server certificate or CA bundle}
owner=${3:?Pass the disposable owner email}
password_file=${4:?Pass the disposable password file}
if [[ ! $origin =~ ^https://([a-z0-9.-]+)(:([0-9]+))?$ ]]; then
    echo 'Expected a canonical HTTPS origin' >&2
    exit 1
fi
host=${BASH_REMATCH[1]}
port=${BASH_REMATCH[3]:-443}
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
trap 'printf "Native video calls check failed at line %s\n" "$LINENO" >&2' ERR

request() {
    local expected=$1 path=$2 status
    shift 2
    status=$(native_test_request "$scratch/headers" "$scratch/body" \
        --silent --show-error --max-time 35 --noproxy '*' \
        --cacert "$certificate" --resolve "$host:$port:127.0.0.1" "$@" "$origin$path")
    if [ "$status" != "$expected" ]; then
        printf 'Expected HTTP %s, received %s for %s\n' "$expected" "$status" "$path" >&2
        return 1
    fi
}

printf '%s' "$(cat "$password_file")" > "$scratch/password"
request 200 /api/v1/fetch_api_key --data-urlencode "username=$owner" \
    --data-urlencode "password@$scratch/password"
jq -er --arg owner "$owner" '
    select(.email == $owner and (.api_key | test("^[A-Za-z0-9]{32}$")))
    | "user = \"" + .email + ":" + .api_key + "\""
' "$scratch/body" >"$scratch/auth"
auth=(--config "$scratch/auth")
request 200 /api/v1/register "${auth[@]}" --data-urlencode 'event_types=["realm"]'
queue=$(jq -er '
    select(.realm_available_video_chat_providers == {
        disabled: {name: "None", id: 0},
        jitsi_meet: {name: "Jitsi Meet", id: 1},
        constructor_groups: {name: "Constructor Groups", id: 6},
        nextcloud_talk: {name: "Nextcloud Talk", id: 7}
    }) | .queue_id | strings
' "$scratch/body")
old_provider=$(jq -er '.realm_video_chat_provider | numbers' "$scratch/body")

request 400 /api/v1/realm "${auth[@]}" --request PATCH --data-urlencode video_chat_provider=9
jq -e '.msg == "Invalid video_chat_provider 9"' "$scratch/body" >/dev/null
request 200 /api/v1/realm "${auth[@]}" --request PATCH --data-urlencode video_chat_provider=7
jq -e '.video_chat_provider == 7' "$scratch/body" >/dev/null
request 200 /api/v1/events "${auth[@]}" --get --data-urlencode "queue_id=$queue" \
    --data-urlencode last_event_id=-1
jq -e '.events[] | select(.type == "realm" and .op == "update"
    and .property == "video_chat_provider" and .value == 7)' "$scratch/body" >/dev/null

nextcloud=calls/nextcloud_talk/create
groups=calls/constructorgroups/create
request 401 "/api/v1/$nextcloud" --data-urlencode 'room_name=Fixture room'
request 200 "/api/v1/$nextcloud" "${auth[@]}" --data-urlencode 'room_name=Fixture room'
jq -e '.url == "http://video-provider:19092/index.php/call/talk-fixture"' "$scratch/body" >/dev/null
request 200 "/api/v1/$groups" "${auth[@]}" --data-urlencode client=NativeCompose
jq -e '.url == "https://groups.example.test/room/fixture"' "$scratch/body" >/dev/null

cookies=(--cookie "$scratch/cookies" --cookie-jar "$scratch/cookies")
touch "$scratch/cookies"
request 200 /login/ "${cookies[@]}"
login_csrf=$(sed -n 's/.*name="csrfmiddlewaretoken" value="\([A-Za-z0-9]*\)".*/\1/p' "$scratch/body")
test "${#login_csrf}" = 64
request 302 /accounts/login/ "${cookies[@]}" --header "Origin: $origin" \
    --data-urlencode "username=$owner" --data-urlencode "password@$scratch/password" \
    --data-urlencode "csrfmiddlewaretoken=$login_csrf"
csrf=$(awk '$6 == "__Host-zulip-csrf" { print $7 }' "$scratch/cookies")
test "${#csrf}" = 32
browser=("${cookies[@]}" --header 'X-Requested-With: XMLHttpRequest' --header "Origin: $origin")
request 403 "/json/$groups" "${browser[@]}" --data-urlencode client=NativeCompose
browser+=(--header "X-CSRFToken: $csrf")
request 200 /json/realm "${browser[@]}" --request PATCH --data-urlencode video_chat_provider=6
jq -e '.video_chat_provider == 6' "$scratch/body" >/dev/null
request 200 "/json/$groups" "${browser[@]}" --data-urlencode client=NativeCompose
jq -e '.url == "https://groups.example.test/room/fixture"' "$scratch/body" >/dev/null
request 200 "/json/$nextcloud" "${browser[@]}" --data-urlencode 'room_name=Browser fixture'
jq -e '.url == "http://video-provider:19092/index.php/call/talk-fixture"' "$scratch/body" >/dev/null

request 200 /api/v1/realm "${auth[@]}" --request PATCH --data-urlencode "video_chat_provider=$old_provider"
request 200 /api/v1/events "${auth[@]}" --request DELETE --data-urlencode "queue_id=$queue"
echo 'Native HTTPS registered video providers, changed the organization setting, and created rooms through both API and browser routes.'
