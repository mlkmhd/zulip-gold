#!/bin/bash
# Exercise the configured provider and native renderer through the HTTPS gateway.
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
trap 'printf "Native message summary check failed at line %s\n" "$LINENO" >&2' ERR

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
request 200 /api/v1/fetch_api_key --data-urlencode "username=$owner" --data-urlencode "password@$scratch/password"
jq -er --arg owner "$owner" '
    select(.email == $owner and (.api_key | test("^[A-Za-z0-9]{32}$")))
    | "user = \"" + .email + ":" + .api_key + "\""
' "$scratch/body" >"$scratch/auth"
auth=(--config "$scratch/auth")
topic="Native summary ${scratch##*.}"
narrow=$(jq -cn --arg topic "$topic" '[["channel","general"],["topic",$topic]]')
summary=/api/v1/messages/summary
request 405 "$summary" "${auth[@]}" --head
request 200 /api/v1/messages "${auth[@]}" --head --get \
    --data-urlencode anchor=newest --data-urlencode num_before=1 --data-urlencode num_after=0
request 401 "$summary" --get --data-urlencode "narrow=$narrow"
request 400 "$summary" "${auth[@]}" --get --data-urlencode "narrow=$narrow"
jq -e '.msg == "No messages in conversation to summarize"' "$scratch/body" >/dev/null
request 200 /api/v1/messages "${auth[@]}" --data-urlencode type=stream --data-urlencode to=general \
    --data-urlencode "topic=$topic" --data-urlencode 'content=The meeting will take place on Friday.'
message=$(jq -er '.id | numbers' "$scratch/body")
request 200 "$summary" "${auth[@]}" --get --data-urlencode "narrow=$narrow"
jq -e '.result == "success" and (.summary | contains("<strong>verified</strong>"))' "$scratch/body" >/dev/null
request 200 "/api/v1/messages/$message" "${auth[@]}" --request DELETE
echo 'Native HTTPS rendered a provider summary for an accessible topic.'
