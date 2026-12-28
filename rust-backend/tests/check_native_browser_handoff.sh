#!/bin/bash
# Exercise one-time sign-in with a disposable Redis login value and account.
set -Eeuo pipefail
umask 077

origin=${1:?Pass the HTTPS organization origin}
certificate=${2:?Pass the disposable TLS certificate}
email=${3:?Pass the disposable account email}
subdomain=${4?Pass the organization subdomain or an empty string for the root organization}
if [[ ! $origin =~ ^https://([a-z0-9.-]+)(:([0-9]+))?$ ]]; then
    echo 'Expected a canonical HTTPS origin' >&2
    exit 1
fi
host=${BASH_REMATCH[1]}
port=${BASH_REMATCH[3]:-443}
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
trap 'printf "Browser handoff check failed at line %s\n" "$LINENO" >&2' ERR

request() {
    curl --silent --show-error --max-time 60 --noproxy '*' \
        --cacert "$certificate" --resolve "$host:$port:127.0.0.1" \
        --output "$scratch/body" --dump-header "$scratch/headers" --write-out '%{http_code}' "$@"
}

store_handoff() {
    jq -cn --arg email "$email" --arg realm "$2" '{
        email: $email, subdomain: $realm, is_signup: false, redirect_to: "/#channels"
    }' | docker compose exec -T auth-redis sh -ec '
        export REDISCLI_AUTH
        REDISCLI_AUTH=$(cat /run/secrets/password_redis_password)
        exec redis-cli -x SETEX "$1" 300
    ' redis "login_key_$1" | grep -Fxq OK
}

wrong_realm="other-$subdomain"
wrong_token=$(openssl rand -hex 16)
store_handoff "$wrong_token" "$wrong_realm"
test "$(request "$origin/accounts/login/subdomain/$wrong_token")" = 400

token=$(openssl rand -hex 16)
store_handoff "$token" "$subdomain"
handoff="$origin/accounts/login/subdomain/$token"
test "$(request --cookie-jar "$scratch/cookies" "$handoff")" = 302
grep -Fqi "Location: $origin/#channels" "$scratch/headers"
grep -qi '^cache-control: no-store' "$scratch/headers"
grep -qi '^set-cookie: __Host-zulip-session=.*httponly.*path=/.*samesite=lax.*secure' "$scratch/headers"
test "$(request "$handoff")" = 400
jq -e '.result == "error" and .msg == "Invalid browser sign-in token"' "$scratch/body" >/dev/null

test "$(request --cookie "$scratch/cookies" --header 'X-Requested-With: XMLHttpRequest' \
    "$origin/json/users/me/alert_words")" = 200
jq -e '.result == "success"' "$scratch/body" >/dev/null
csrf=$(awk '$6 == "__Host-zulip-csrf" { print $7 }' "$scratch/cookies")
test "${#csrf}" = 32
test "$(request --cookie "$scratch/cookies" --header "Origin: $origin" \
    --data-urlencode "csrfmiddlewaretoken=$csrf" "$origin/accounts/logout/")" = 302
test "$(request --cookie "$scratch/cookies" --header 'X-Requested-With: XMLHttpRequest' \
    "$origin/json/users/me/alert_words")" = 401
echo 'Native HTTPS consumed a browser sign-in handoff once and issued a revocable session.'
