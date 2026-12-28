#!/bin/bash
# Verify native push test routes against a disposable loopback bouncer.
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

printf '%s' "$(cat "$password")" >"$scratch/password"
request 200 /api/v1/fetch_api_key --data-urlencode "username=$owner" --data-urlencode "password@$scratch/password"
jq -er --arg owner "$owner" '
    select(.email == $owner and (.api_key | test("^[A-Za-z0-9]{32}$")))
    | "user = \"" + .email + ":" + .api_key + "\""
' "$scratch/body" >"$scratch/auth"

path=mobile_push/test_notification
request 401 "/api/v1/$path" --data-urlencode token=native-push-fixture-owner
request 400 "/api/v1/$path" --config "$scratch/auth" --data-urlencode token=native-push-fixture-other
jq -e '.code == "INVALID_PUSH_DEVICE_TOKEN"' "$scratch/body" >/dev/null
request 200 "/api/v1/$path" --config "$scratch/auth" --data-urlencode token=native-push-fixture-owner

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
request 200 "/json/$path" "${cookies[@]}" --header "Origin: $origin" \
    --header "X-CSRFToken: $csrf" --header 'X-Requested-With: XMLHttpRequest' \
    --data-urlencode token=native-push-fixture-owner
echo 'Native API and browser requests reached the test bouncer for the authenticated account.'

if [ -n "${ZULIP_NATIVE_TEST_FOREIGN_E2EE_DEVICE:-}" ]; then
    endpoint=mobile_push/e2ee/test_notification
    request 401 "/api/v1/$endpoint" --request POST
    request 400 "/api/v1/$endpoint" --config "$scratch/auth" \
        --data-urlencode "device_id=$ZULIP_NATIVE_TEST_FOREIGN_E2EE_DEVICE"
    jq -e '.code == "NO_ACTIVE_PUSH_DEVICE"' "$scratch/body" >/dev/null
    request 200 "/api/v1/$endpoint" --config "$scratch/auth" --request POST
    request 400 "/json/$endpoint" "${cookies[@]}" --header "Origin: $origin" \
        --header "X-CSRFToken: $csrf" --header 'X-Requested-With: XMLHttpRequest' \
        --data-urlencode "device_id=$ZULIP_NATIVE_TEST_FOREIGN_E2EE_DEVICE"
    jq -e '.code == "NO_ACTIVE_PUSH_DEVICE"' "$scratch/body" >/dev/null
    echo 'Native encrypted push reached the bouncer and rejected an unrelated device.'
fi
