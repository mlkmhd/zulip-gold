#!/bin/bash
# Verify authorization and credential replacement for the native bot-key routes.
set -Eeuo pipefail
umask 077

source "$(dirname -- "${BASH_SOURCE[0]}")/native_http_requests.sh"
origin=${1:?Pass the HTTPS organization origin}
certificate=${2:?Pass the server certificate}
owner=${3:?Pass the disposable account email}
password=${4:?Pass the disposable password file}
fixtures=${5:?Pass the disposable account fixtures}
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

for account in rotation-bot rotation-admin rotation-member rotation-guest; do
    jq -er --arg name "$account" '.[$name] | "user = \"" + .email + ":" + .key + "\""' \
        "$fixtures" >"$scratch/$account"
done
bot=$(jq -er '."rotation-bot".id | numbers' "$fixtures")
path="bots/$bot/api_key"
printf '%s' "$(cat "$password")" >"$scratch/password"
request 200 /api/v1/fetch_api_key --data-urlencode "username=$owner" --data-urlencode "password@$scratch/password"
jq -er --arg owner "$owner" '
    select(.email == $owner and (.api_key | test("^[A-Za-z0-9]{32}$")))
    | "user = \"" + .email + ":" + .api_key + "\""
' "$scratch/body" >"$scratch/owner-auth"

request 401 "/api/v1/$path/regenerate" --request POST
request 400 "/api/v1/$path/regenerate" --request POST --config "$scratch/rotation-bot"
jq -e '.msg == "This endpoint does not accept bot requests."' "$scratch/body" >/dev/null
request 400 "/api/v1/$path/regenerate" --request POST --config "$scratch/rotation-guest"
jq -e '.msg == "Not allowed for guest users"' "$scratch/body" >/dev/null
request 400 "/api/v1/$path/regenerate" --request POST --config "$scratch/rotation-member"
jq -e '.msg == "Insufficient permission"' "$scratch/body" >/dev/null
request 400 "/api/v1/$path/regenerate" --request POST --config "$scratch/rotation-admin"
jq -e '.code == "UNAUTHORIZED_PRINCIPAL" and .msg == "Must be an organization owner"' "$scratch/body" >/dev/null
request 400 /api/v1/bots/2147483648/api_key/regenerate --request POST --config "$scratch/owner-auth"
jq -e '.msg == "No such bot"' "$scratch/body" >/dev/null

request 200 "/api/v1/$path" --config "$scratch/owner-auth"
original=$(jq -er '.api_key' "$scratch/body")
test "$original" = "$(jq -er '."rotation-bot".key' "$fixtures")"
request 200 "/api/v1/$path/regenerate" --request POST --config "$scratch/owner-auth"
grep -iq '^cache-control: .*no-store' "$scratch/headers"
first=$(jq -er '.api_key | select(test("^[A-Za-z0-9]{32}$"))' "$scratch/body")
test "$first" != "$original"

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
request 200 "/json/$path/regenerate" "${cookies[@]}" --request POST --header "Origin: $origin" \
    --header "X-CSRFToken: $csrf" --header 'X-Requested-With: XMLHttpRequest'
grep -iq '^cache-control: .*no-store' "$scratch/headers"
replacement=$(jq -er '.api_key | select(test("^[A-Za-z0-9]{32}$"))' "$scratch/body")
test "$replacement" != "$original" && test "$replacement" != "$first"
request 200 "/api/v1/$path" --config "$scratch/owner-auth"
test "$(jq -er '.api_key' "$scratch/body")" = "$replacement"
email=$(jq -er '."rotation-bot".email' "$fixtures")
request 401 /api/v1/users/me/alert_words --config "$scratch/rotation-bot"
printf 'user = "%s:%s"\n' "$email" "$first" >"$scratch/previous"
request 401 /api/v1/users/me/alert_words --config "$scratch/previous"
printf 'user = "%s:%s"\n' "$email" "$replacement" >"$scratch/replacement"
request 200 /api/v1/users/me/alert_words --config "$scratch/replacement"
echo 'Native bot API keys rotated over Basic authentication and signed browser sessions.'
