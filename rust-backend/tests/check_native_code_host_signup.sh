#!/bin/bash
set -Eeuo pipefail
umask 077
source "$(dirname -- "${BASH_SOURCE[0]}")/native_http_requests.sh"
origin=${1:?Pass the HTTPS organization origin}
certificate=${2:?Pass the trusted server certificate}
github=${3:?Pass the GitHub provider fixture}
gitlab=${4:?Pass the GitLab provider fixture}
[[ "$origin" =~ ^https://([a-z0-9.-]+)(:([0-9]+))?$ ]]
host=${BASH_REMATCH[1]}
port=${BASH_REMATCH[3]:-443}
scratch=$(mktemp -d)
cp -p "$github/emails.json" "$scratch/github.json"
cp -p "$gitlab/user.json" "$scratch/gitlab.json"
trap 'install -m 644 "$scratch/github.json" "$github/emails.json"; install -m 644 "$scratch/gitlab.json" "$gitlab/user.json"; rm -rf -- "$scratch"' EXIT
trap 'printf "Native code provider signup failed at line %s\n" "$LINENO" >&2' ERR
cat >"$github/emails.json" <<'JSON'
[
    {"email":"github-signup@example.test","verified":true,"primary":true},
    {"email":"github-signup-alternate@example.test","verified":true,"primary":false},
    {"email":"github-unverified@example.test","verified":false,"primary":false}
]
JSON
cat >"$gitlab/user.json" <<'JSON'
{"email":"gitlab-signup@example.test","public_email":"unused@example.test","state":"active"}
JSON
request() {
    local expected=$1 path=$2 status
    shift 2
    status=$(native_test_request "$scratch/headers" "$scratch/body" \
        --silent --show-error --max-time 60 --noproxy '*' --cacert "$certificate" \
        --resolve "$host:$port:127.0.0.1" "$@" "$origin$path")
    if [ "$status" != "$expected" ]; then
        printf 'Expected HTTP %s, received %s for %s\n' "$expected" "$status" "$path" >&2
        return 1
    fi
}
for provider in github gitlab; do
    path="/accounts/register/social/$provider"
    request 200 /register/
    grep -Fq "href=\"$path\"" "$scratch/body"
    request 302 "$path" --cookie-jar "$scratch/flow" --get --data-urlencode 'next=/#channels'
    location=$(awk 'tolower($1)=="location:" {sub(/\r$/, "", $2); print $2}' "$scratch/headers")
    state=$(tr '&' '\n' <<<"${location#*\?}" | sed -n 's/^state=//p')
    [[ "$state" =~ ^[a-zA-Z0-9_-]{22,128}$ ]]
    if [ "$provider" = github ]; then
        request 200 /complete/github/ --cookie "$scratch/flow" --cookie-jar "$scratch/selection" \
            --get --data-urlencode code=fixture --data-urlencode "state=$state"
        grep -Fq 'github-signup@example.test' "$scratch/body"
        grep -Fq 'github-signup-alternate@example.test' "$scratch/body"
        ! grep -Fq 'github-unverified@example.test' "$scratch/body"
        selected=$(sed -n 's/.*name="account" value="\([0-9]*\)">github-signup-alternate@example.test<.*/\1/p' "$scratch/body")
        [[ "$selected" =~ ^[0-9]+$ ]]
        csrf=$(sed -n 's/.*name="csrf" value="\([A-Za-z0-9]*\)".*/\1/p' "$scratch/body")
        request 302 /complete/github/select/ --cookie "$scratch/selection" --cookie-jar "$scratch/signup" \
            --header "Origin: $origin" --data-urlencode "csrf=$csrf" --data-urlencode "account=$selected"
        email=github-signup-alternate@example.test
    else
        request 302 /complete/gitlab/ --cookie "$scratch/flow" --cookie-jar "$scratch/signup" \
            --get --data-urlencode code=fixture --data-urlencode "state=$state"
        email=gitlab-signup@example.test
    fi
    grep -Fqi 'Location: /accounts/finish-registration/' "$scratch/headers"
    request 200 /accounts/finish-registration/ --cookie "$scratch/signup" --cookie-jar "$scratch/signup"
    ! grep -Fq 'type="password"' "$scratch/body"
    token=$(sed -n 's/.*name="csrfmiddlewaretoken" value="\([A-Za-z0-9]*\)".*/\1/p' "$scratch/body")
    request 302 /accounts/finish-registration/ --cookie "$scratch/signup" --cookie-jar "$scratch/created" \
        --header "Origin: $origin" --data-urlencode "csrfmiddlewaretoken=$token" \
        --data-urlencode 'full_name=Code Hosting Member'
    grep -Fqi "Location: $origin/#channels" "$scratch/headers"
    request 200 /json/users/me --cookie "$scratch/created"
    jq -e --arg email "$email" '.delivery_email==$email' "$scratch/body" >/dev/null
done
printf 'Native provider signup used a selected verified GitHub address and the GitLab primary address.\n'
