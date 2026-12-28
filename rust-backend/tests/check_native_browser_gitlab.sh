#!/bin/bash
# Verify that the native browser signs in with the GitLab primary email.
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
login=/accounts/login/social/gitlab
callback=/complete/gitlab/
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
trap 'printf "Native GitLab check failed at line %s\n" "$LINENO" >&2' ERR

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
[[ "$location" == 'https://gitlab-provider:19445/oauth/authorize?'* ]]
[[ "$location" == *'code_challenge_method=S256'* && "$location" == *'scope=read_user'* ]]
state=$(printf '%s\n' "${location#*\?}" | tr '&' '\n' | sed -n 's/^state=//p')
[[ "$state" =~ ^[A-Za-z0-9_-]{22,128}$ ]]
request 400 "$callback" --get --data-urlencode code=fixture --data-urlencode "state=$state"
request 400 /complete/github/ --cookie "$scratch/flow" --get --data-urlencode code=fixture --data-urlencode "state=$state"
request 302 "$callback" --cookie "$scratch/flow" --cookie-jar "$scratch/session" \
    --get --data-urlencode code=fixture --data-urlencode "state=$state"
grep -Fqi "Location: $origin/#channels" "$scratch/headers"
grep -iq '^cache-control: no-store' "$scratch/headers"
request 400 "$callback" --cookie "$scratch/flow" --get --data-urlencode code=fixture --data-urlencode "state=$state"
request 200 /json/users/me/alert_words --cookie "$scratch/session" --header 'X-Requested-With: XMLHttpRequest'
jq -e '.result == "success" and (.alert_words | index("gitlab-primary-fixture") != null)' "$scratch/body" >/dev/null
echo 'Native HTTPS signed in to the GitLab primary email with a one-time OAuth state.'
