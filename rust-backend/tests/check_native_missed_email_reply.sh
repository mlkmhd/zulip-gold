#!/bin/bash
set -Eeuo pipefail
umask 077

source "$(dirname -- "${BASH_SOURCE[0]}")/native_http_requests.sh"

origin=${1:?Pass the HTTPS organization origin}
certificate=${2:?Pass the trusted server certificate}
auth_file=${3:?Pass the notification recipient API credentials}
address_file=${4:?Pass the reply address from the SMTP fixture}
conversation=${5:?Pass channel or direct}
shift 5
test "$conversation" = channel || test "$conversation" = direct
if [[ ! $origin =~ ^https://([a-z0-9.-]+)(:([0-9]+))?$ ]] || [ "$#" -eq 0 ]; then
    echo "Pass a canonical HTTPS origin and notification reply delivery command" >&2
    exit 1
fi
host=${BASH_REMATCH[1]}
port=${BASH_REMATCH[3]:-443}
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
trap 'printf "Native missed email reply check failed at line %s\n" "$LINENO" >&2' ERR

request() {
    local path=$1 status
    shift
    status=$(native_test_request "$scratch/headers" "$scratch/response" \
        --silent --show-error --max-time 35 --noproxy '*' --config "$auth_file" \
        --cacert "$certificate" --resolve "$host:$port:127.0.0.1" "$@" "$origin$path")
    if [ "$status" != 200 ]; then
        printf 'Expected HTTP 200 for %s, received %s\n' "$path" "$status" >&2
        return 1
    fi
    jq -e '.result == "success"' "$scratch/response" >/dev/null
}

request /api/v1/users/me
recipient=$(jq -er '.user_id | numbers' "$scratch/response")
request /api/v1/register --data-urlencode 'event_types=["message"]' --data-urlencode 'fetch_event_types=[]'
queue=$(jq -er '.queue_id | strings' "$scratch/response")

reply() {
    local delivery=$1
    shift
    printf '%s %s\r\nFrom: Other Sender <other@example.test>\r\nSubject: A changed email subject\r\n' "$(cat "$address_file")" "$delivery"
    if [ "$#" -gt 0 ]; then printf 'Auto-Submitted: auto-replied\r\n'; fi
    printf 'Content-Type: text/plain; charset=utf-8\r\n\r\nThis is my notification reply.\r\n'
}
reply missed-automatic automatic | "$@"
reply missed-conversation-reply | "$@"
reply missed-conversation-reply | "$@"

for attempt in {1..40}; do
    request /api/v1/events --get --data-urlencode "queue_id=$queue" \
        --data-urlencode 'last_event_id=-1' --data-urlencode 'dont_block=true'
    if jq -e --argjson recipient "$recipient" --arg conversation "$conversation" '
        [.events[] | select(.type == "message")] | length == 1 and
        (if $conversation == "channel"
            then .[0].message.type == "stream" and .[0].message.subject == "Notification reply fixture"
            else .[0].message.type == "private"
        end) and
        .[0].message.sender_id == $recipient and
        (.[0].message.content | contains("This is my notification reply."))
    ' "$scratch/response" >/dev/null; then
        echo 'The native notification reply returned to the original conversation and ignored the automated response.'
        exit 0
    fi
    sleep .25
done
exit 1
