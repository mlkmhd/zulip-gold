#!/bin/bash
# Verify native cookies and session authentication for a disposable JWT issuer.
set -Eeuo pipefail
umask 077

origin=${1:?Pass the HTTPS organization origin}
certificate=${2:?Pass the disposable TLS certificate}
owner=${3:?Pass the disposable owner email}
key=${4:?Pass the disposable signing key file}
exercise_api=${5:-no}
if [[ ! $origin =~ ^https://([a-z0-9.-]+)(:([0-9]+))?$ ]]; then
    echo 'Expected a canonical HTTPS origin' >&2
    exit 1
fi
host=${BASH_REMATCH[1]}
port=${BASH_REMATCH[3]:-443}
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
trap 'printf "Browser JWT check failed at line %s\n" "$LINENO" >&2' ERR

request() {
    curl --silent --show-error --max-time 60 --noproxy '*' \
        --cacert "$certificate" --resolve "$host:$port:127.0.0.1" \
        --output "$scratch/body" --dump-header "$scratch/headers" --write-out '%{http_code}' "$@"
}

base64_url() { base64 | tr -d '=\n' | tr '/+' '_-'; }
sign_token() {
    local expires=$1 header payload signature
    header=$(printf '%s' '{"alg":"HS256","typ":"JWT"}' | base64_url)
    payload=$(jq -cn --arg email "$owner" --argjson exp "$expires" '{email: $email, exp: $exp}' | base64_url)
    signature=$(printf '%s' "$header.$payload" | openssl dgst -sha256 -hmac "$(cat "$key")" -binary | base64_url)
    printf '%s.%s.%s' "$header" "$payload" "$signature" >"$scratch/token"
}

sign_in="$origin/accounts/login/jwt/"
test "$(request --data-urlencode token= "$sign_in")" = 400
jq -e '.result == "error" and .msg == "No JSON web token passed in request"' "$scratch/body" >/dev/null
sign_token "$(($(date +%s) - 60))"
test "$(request --data-urlencode "token@$scratch/token" "$sign_in")" = 400
jq -e '.result == "error" and .msg == "Bad JSON web token"' "$scratch/body" >/dev/null

sign_token "$(($(date +%s) + 60))"
test "$(request --cookie-jar "$scratch/cookies" --data-urlencode "token@$scratch/token" "$sign_in")" = 302
grep -Fqi "Location: $origin" "$scratch/headers"
grep -qi '^set-cookie: __Host-zulip-session=.*httponly.*path=/.*samesite=lax.*secure' "$scratch/headers"
grep -qi '^set-cookie: __Host-zulip-csrf=.*httponly.*path=/.*samesite=lax.*secure' "$scratch/headers"
browser_request=(--cookie "$scratch/cookies" --header 'X-Requested-With: XMLHttpRequest')
test "$(request "${browser_request[@]}" "$origin/json/users/me/alert_words")" = 200
jq -e '.result == "success"' "$scratch/body" >/dev/null
csrf=$(awk '$6 == "__Host-zulip-csrf" { print $7 }' "$scratch/cookies")
test "${#csrf}" = 32
test "$(request --cookie "$scratch/cookies" --header "Origin: $origin" \
    --data-urlencode "csrfmiddlewaretoken=$csrf" "$origin/accounts/logout/")" = 302
grep -qi '^set-cookie: __Host-zulip-session=.*max-age=0.*secure' "$scratch/headers"
test "$(request "${browser_request[@]}" "$origin/json/users/me/alert_words")" = 401
echo 'Native HTTPS verified JWT expiry, issued a browser session and revoked it on logout.'

if [ "$exercise_api" = yes ]; then
    api="$origin/api/v1/jwt/fetch_api_key"
    test "$(request --data-urlencode token= "$api")" = 400
    jq -e '.result == "error" and .msg == "No JSON web token passed in request"' "$scratch/body" >/dev/null
    sign_token "$(($(date +%s) - 60))"
    test "$(request --data-urlencode "token@$scratch/token" "$api")" = 400
    jq -e '.result == "error" and .msg == "Bad JSON web token"' "$scratch/body" >/dev/null
    sign_token "$(($(date +%s) + 60))"
    test "$(request --data-urlencode "token@$scratch/token" "$api")" = 200
    jq -e --arg email "$owner" '.result == "success" and .email == $email and (.api_key | test("^[A-Za-z0-9]{32}$"))' \
        "$scratch/body" >/dev/null
    jq -e 'has("user") | not' "$scratch/body" >/dev/null
    cp "$scratch/body" "$scratch/exchange"
    test "$(request --data-urlencode "token@$scratch/token" --data-urlencode include_profile=true "$api")" = 200
    grep -qi '^cache-control: no-store' "$scratch/headers"
    jq -e --slurpfile exchange "$scratch/exchange" --arg email "$owner" '
        .result == "success" and .email == $email and .api_key == $exchange[0].api_key
        and (.user | .delivery_email == $email and .is_active and .is_owner
            and (.user_id | type == "number") and (.avatar_url | type == "string")
            and (has("profile_data") | not))' "$scratch/body" >/dev/null
    echo 'Native HTTPS exchanged a valid JWT and returned its optional account profile.'
fi
