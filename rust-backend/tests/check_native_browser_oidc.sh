#!/bin/bash
# Exercise authorization-code sign-in against a disposable HTTPS provider.
set -Eeuo pipefail
umask 077

origin=${1:?Pass the HTTPS organization origin}
certificate=${2:?Pass the trusted server certificate or CA bundle}
owner=${3:?Pass the existing account email}
provider=${4:?Pass the disposable provider directory}
if [[ ! $origin =~ ^https://([a-z0-9.-]+)(:([0-9]+))?$ ]]; then
    echo 'Expected a canonical HTTPS origin' >&2
    exit 1
fi
host=${BASH_REMATCH[1]}
port=${BASH_REMATCH[3]:-443}
issuer=https://oidc-provider:19443
login=/accounts/login/social/oidc/fixture
callback=/complete/oidc/
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
trap 'printf "Native OpenID Connect check failed at line %s\n" "$LINENO" >&2' ERR

request() {
    local expected=$1 path=$2 status
    shift 2
    status=$(curl --silent --show-error --max-time 60 --noproxy '*' \
        --cacert "$certificate" --resolve "$host:$port:127.0.0.1" \
        --output "$scratch/body" --dump-header "$scratch/headers" --write-out '%{http_code}' \
        "$@" "$origin$path")
    if [ "$status" != "$expected" ]; then
        printf 'Expected HTTP %s, received %s for %s\n' "$expected" "$status" "$path" >&2
        return 1
    fi
}

url_parameter() {
    printf '%s\n' "${1#*\?}" | tr '&' '\n' | sed -n "s/^$2=//p"
}

new_flow() {
    local location
    request 302 "$login" --retry 4 --retry-delay 1 --cookie-jar "$scratch/flow" \
        --get --data-urlencode 'next=/#channels'
    location=$(awk 'tolower($1) == "location:" {sub(/\r$/, "", $2); print $2}' "$scratch/headers")
    [[ "$location" == "$issuer/authorize?"* ]]
    test "$(url_parameter "$location" code_challenge_method)" = S256
    test "$(url_parameter "$location" response_type)" = code
    test "${#location}" -gt 100
    state=$(url_parameter "$location" state)
    nonce=$(url_parameter "$location" nonce)
    [[ "$state" =~ ^[A-Za-z0-9_-]{22,128}$ && "$nonce" =~ ^[A-Za-z0-9_-]{22,128}$ ]]
    grep -qi '^cache-control: no-store' "$scratch/headers"
    grep -qi '^referrer-policy: no-referrer' "$scratch/headers"
    grep -qi '^set-cookie: __Host-zulip-oidc=.*path=/.*secure.*httponly.*samesite=lax' "$scratch/headers"
}

base64url() {
    openssl base64 -A | tr '+/' '-_' | tr -d '='
}

issue_token() {
    local signed token now
    now=$(date +%s)
    signed=$(printf '%s' '{"alg":"RS256","kid":"fixture"}' | base64url).$(
        jq -cn --arg issuer "$issuer" --arg nonce "$1" --arg email "$owner" \
            --arg audience "${3:-zulip-native-fixture}" --argjson now "$now" --argjson verified "$2" '{
                iss:$issuer, sub:"fixture-subject", aud:$audience,
                iat:$now, exp:($now + 180), nonce:$nonce, email:$email, email_verified:$verified
            }' | base64url
    )
    token=$signed.$(printf '%s' "$signed" | openssl dgst -sha256 -sign "$provider/signing.pem" | base64url)
    jq -n --arg token "$token" '{access_token:"fixture-access", token_type:"Bearer", id_token:$token}' \
        >"$provider/public/token.tmp"
    chmod 644 "$provider/public/token.tmp"
    mv "$provider/public/token.tmp" "$provider/public/token-response.json"
}

request 200 /login/
grep -Fq "href=\"$login\"" "$scratch/body"
new_flow
issue_token extra-"$nonce" true
request 400 "$callback" --cookie "$scratch/flow" \
    --get --data-urlencode code=fixture --data-urlencode "state=$state"
test "$(jq -er .msg "$scratch/body")" = 'Invalid OpenID Connect sign-in'

new_flow
issue_token "$nonce" false
request 400 "$callback" --cookie "$scratch/flow" \
    --get --data-urlencode code=fixture --data-urlencode "state=$state"

new_flow
issue_token "$nonce" true other-client
request 400 "$callback" --cookie "$scratch/flow" \
    --get --data-urlencode code=fixture --data-urlencode "state=$state"

new_flow
issue_token "$nonce" true
request 400 "$callback" --get --data-urlencode code=fixture --data-urlencode "state=$state"
request 302 "$callback" --cookie "$scratch/flow" --cookie-jar "$scratch/session" \
    --get --data-urlencode code=fixture --data-urlencode "state=$state" --data-urlencode "iss=$issuer"
grep -Fqi "Location: $origin/#channels" "$scratch/headers"
grep -qi '^cache-control: no-store' "$scratch/headers"
grep -qi '^set-cookie: __Host-zulip-session=.*httponly.*path=/.*samesite=lax.*secure' "$scratch/headers"
request 400 "$callback" --cookie "$scratch/flow" \
    --get --data-urlencode code=fixture --data-urlencode "state=$state"
request 200 /json/users/me/alert_words --cookie "$scratch/session" --header 'X-Requested-With: XMLHttpRequest'
jq -e '.result == "success"' "$scratch/body" >/dev/null
csrf=$(awk '$6 == "__Host-zulip-csrf" { print $7 }' "$scratch/session")
test "${#csrf}" = 32
request 302 /accounts/logout/ --cookie "$scratch/session" --header "Origin: $origin" \
    --data-urlencode "csrfmiddlewaretoken=$csrf"
request 401 /json/users/me/alert_words --cookie "$scratch/session" --header 'X-Requested-With: XMLHttpRequest'
echo 'Native HTTPS verified OpenID Connect login, consumed callback state, and revoked the browser session.'
