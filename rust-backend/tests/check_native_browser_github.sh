#!/bin/bash
# Exercise GitHub account selection against a disposable HTTPS provider.
set -Eeuo pipefail
umask 077

source "$(dirname -- "${BASH_SOURCE[0]}")/native_http_requests.sh"
origin=${1:?Pass the HTTPS organization origin}
certificate=${2:?Pass the trusted server certificate}
if [[ ! $origin =~ ^https://([a-z0-9.-]+)(:([0-9]+))?$ ]]; then
    echo 'Expected a canonical HTTPS origin' >&2
    exit 1
fi
host=${BASH_REMATCH[1]}
port=${BASH_REMATCH[3]:-443}
login=/accounts/login/social/github
callback=/complete/github/
selection_path=/complete/github/select/
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
trap 'printf "Native GitHub check failed at line %s\n" "$LINENO" >&2' ERR

request() {
    local expected=$1 path=$2 status
    shift 2
    status=$(native_test_request "$scratch/headers" "$scratch/body" \
        --silent --show-error --max-time 60 --noproxy '*' \
        --cacert "$certificate" --resolve "$host:$port:127.0.0.1" "$@" "$origin$path")
    if [ "$status" != "$expected" ]; then
        printf 'Expected HTTP %s, received %s for %s\n' "$expected" "$status" "$path" >&2
        return 1
    fi
}

request 200 /login/
grep -Fq "href=\"$login\"" "$scratch/body"
request 400 "$login" --get --data-urlencode 'next=//example.invalid'
request 302 "$login" --cookie-jar "$scratch/flow" --get --data-urlencode 'next=/#channels'
location=$(awk 'tolower($1) == "location:" {sub(/\r$/, "", $2); print $2}' "$scratch/headers")
[[ "$location" == 'https://github-provider:19444/login/oauth/authorize?'* ]]
[[ "$location" == *'code_challenge_method=S256'* && "$location" == *'response_type=code'* ]]
state=$(printf '%s\n' "${location#*\?}" | tr '&' '\n' | sed -n 's/^state=//p')
[[ "$state" =~ ^[A-Za-z0-9_-]{22,128}$ ]]
request 400 "$callback" --get --data-urlencode code=fixture --data-urlencode "state=$state"
request 200 "$callback" --cookie "$scratch/flow" --cookie-jar "$scratch/choice" \
    --get --data-urlencode code=fixture --data-urlencode "state=$state"
grep -Fq 'owner@example.test' "$scratch/body"
grep -Fq 'github-alternate@example.test' "$scratch/body"
if grep -Fq 'github-unverified@example.test' "$scratch/body"; then exit 1; fi
csrf=$(sed -n 's/.*name="csrf" value="\([A-Za-z0-9]*\)".*/\1/p' "$scratch/body")
test "${#csrf}" = 32
request 400 "$callback" --cookie "$scratch/flow" --get --data-urlencode code=fixture --data-urlencode "state=$state"
request 400 "$selection_path" --cookie "$scratch/choice" --header 'Origin: https://example.invalid' \
    --data-urlencode account=1 --data-urlencode "csrf=$csrf"
request 302 "$selection_path" --cookie "$scratch/choice" --cookie-jar "$scratch/session" --header "Origin: $origin" \
    --data-urlencode account=1 --data-urlencode "csrf=$csrf"
grep -Fqi "Location: $origin/#channels" "$scratch/headers"
grep -iq '^cache-control: no-store' "$scratch/headers"
request 400 "$selection_path" --cookie "$scratch/choice" --header "Origin: $origin" \
    --data-urlencode account=1 --data-urlencode "csrf=$csrf"
request 200 /json/users/me/alert_words --cookie "$scratch/session" --header 'X-Requested-With: XMLHttpRequest'
jq -e '.result == "success" and .alert_words == ["github-alternate-fixture"]' "$scratch/body" >/dev/null
echo 'Native HTTPS verified GitHub organization membership and signed in to the selected verified account.'
