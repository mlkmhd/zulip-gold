#!/bin/bash
# Verify API key rotation through the native HTTPS gateway using a disposable account.
set -Eeuo pipefail
umask 077

source "$(dirname -- "${BASH_SOURCE[0]}")/native_http_requests.sh"
origin=${1:?Pass the HTTPS organization origin}
certificate=${2:?Pass the server certificate}
owner=${3:?Pass the disposable account email}
password=${4:?Pass the disposable password file}
if [[ ! $origin =~ ^https://([a-z0-9.-]+)(:([0-9]+))?$ ]]; then
    echo 'Expected a canonical HTTPS origin' >&2
    exit 1
fi
host=${BASH_REMATCH[1]}
port=${BASH_REMATCH[3]:-443}
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT

request() {
    local expected=$1 path=$2 status
    shift 2
    status=$(native_test_request "$scratch/headers" "$scratch/body" \
        --silent --show-error --max-time 30 --noproxy '*' \
        --cacert "$certificate" --resolve "$host:$port:127.0.0.1" \
        "$@" "$origin$path")
    if [ "$status" != "$expected" ]; then
        printf 'Expected HTTP %s, received %s for %s\n' "$expected" "$status" "$path" >&2
        return 1
    fi
}

write_auth() {
    jq -er --arg owner "$owner" '
        select(.result == "success" and (.api_key | test("^[A-Za-z0-9]{32}$")))
        | "user = \"" + $owner + ":" + .api_key + "\""
    ' "$scratch/body" >"$1"
}

printf '%s' "$(cat "$password")" >"$scratch/password"
request 200 /api/v1/fetch_api_key --data-urlencode "username=$owner" --data-urlencode "password@$scratch/password"
write_auth "$scratch/old-auth"
rotation=/api/v1/users/me/api_key/regenerate
request 401 "$rotation" --request POST
request 200 "$rotation" --config "$scratch/old-auth" --request POST
grep -iq '^cache-control: .*no-store' "$scratch/headers"
write_auth "$scratch/new-auth"
if cmp -s "$scratch/old-auth" "$scratch/new-auth"; then
    echo 'API key rotation returned the previous key' >&2
    exit 1
fi
request 401 /api/v1/users/me/alert_words --config "$scratch/old-auth"
request 200 /api/v1/users/me/alert_words --config "$scratch/new-auth"
echo 'Native HTTPS revoked the old key and accepted the replacement.'
