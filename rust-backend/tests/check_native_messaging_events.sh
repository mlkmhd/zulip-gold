#!/bin/bash
# Use the root organization's disposable owner on the native HTTPS event profile.
set -Eeuo pipefail

origin=${1:?Pass the HTTPS organization origin}
certificate=${2:?Pass the trusted server certificate or CA bundle}
owner=${3:?Pass the disposable owner email}
password_file=${4:?Pass the disposable password file}
if [[ ! $origin =~ ^https://([a-z0-9.-]+)(:([0-9]+))?$ ]]; then
    echo "Expected a canonical HTTPS origin" >&2
    exit 1
fi
host=${BASH_REMATCH[1]}
port=${BASH_REMATCH[3]:-443}
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
trap 'printf "Native event check failed at line %s\n" "$LINENO" >&2' ERR

request() {
    local output=$1 path=$2
    shift 2
    curl --silent --show-error --max-time 35 --noproxy '*' \
        --cacert "$certificate" --resolve "$host:$port:127.0.0.1" \
        --output "$scratch/$output.json" --write-out '%{http_code}' \
        "$@" "$origin$path"
}

expect_status() {
    if [ "$1" != "$2" ]; then
        printf 'Expected HTTP %s, received %s\n' "$2" "$1" >&2
        return 1
    fi
}

expect_status "$(printf '%s' "$(cat "$password_file")" |
    request credentials /api/v1/fetch_api_key --data-urlencode "username=$owner" \
        --data-urlencode 'password@-' --data-urlencode client=NativeEventCheck)" 200
jq -er --arg owner "$owner" '
    select(.email == $owner and (.api_key | test("^[A-Za-z0-9]{32}$")))
    | "user = \"" + .email + ":" + .api_key + "\""
' "$scratch/credentials.json" >"$scratch/auth"
auth=(--config "$scratch/auth")
registration=(--data-urlencode 'event_types=["message","heartbeat"]'
              --data-urlencode 'fetch_event_types=[]')
expect_status "$(request unauthorized /api/v1/register "${registration[@]}")" 401
expect_status "$(request unreachable /internal/rust_event_notice --request POST)" 404
expect_status "$(request register /api/v1/register "${auth[@]}" "${registration[@]}")" 200
queue=$(jq -er '
    select(.last_event_id == -1 and (has("max_message_id") | not) and (has("alert_words") | not))
    | .queue_id | strings
' "$scratch/register.json")
poll=("/api/v1/events" "${auth[@]}" --get --data-urlencode "queue_id=$queue")
expect_status "$(request initial "${poll[@]}" --data-urlencode last_event_id=-1 \
    --data-urlencode dont_block=true)" 200
jq -e '.events == []' "$scratch/initial.json" >/dev/null

request waited "${poll[@]}" --data-urlencode last_event_id=-1 >"$scratch/wait-status" &
waiter=$!
sleep 1
kill -0 "$waiter"
content="Native event message ${scratch##*.}"
expect_status "$(request send /api/v1/messages "${auth[@]}" --data-urlencode type=channel \
    --data-urlencode to=general --data-urlencode 'topic=Native event smoke' \
    --data-urlencode "content=$content")" 200
message=$(jq -er '.id | numbers' "$scratch/send.json")
wait "$waiter"
expect_status "$(cat "$scratch/wait-status")" 200
jq -e --arg content "$content" --argjson message "$message" '
    (.events | length == 1) and .events[0].id == 0 and .events[0].type == "message"
    and .events[0].message.id == $message and .events[0].message.content == $content
    and (.events[0].flags | type == "array") and (.events[0] | has("message_dict") | not)
' "$scratch/waited.json" >/dev/null
expect_status "$(request retry "${poll[@]}" --data-urlencode last_event_id=-1 \
    --data-urlencode dont_block=true)" 200
diff -u "$scratch/waited.json" "$scratch/retry.json"
expect_status "$(request acknowledged "${poll[@]}" --data-urlencode last_event_id=0 \
    --data-urlencode dont_block=true)" 200
jq -e '.events == []' "$scratch/acknowledged.json" >/dev/null
expect_status "$(request stale "${poll[@]}" --data-urlencode last_event_id=-1 \
    --data-urlencode dont_block=true)" 400
expect_status "$(request deleted /api/v1/events "${auth[@]}" --request DELETE \
    --data-urlencode "queue_id=$queue")" 200
expect_status "$(request missing "${poll[@]}" --data-urlencode last_event_id=0 \
    --data-urlencode dont_block=true)" 400
jq -e '.code == "BAD_EVENT_QUEUE_ID"' "$scratch/missing.json" >/dev/null
echo "Native long polling, message delivery, acknowledgment and queue deletion passed."
