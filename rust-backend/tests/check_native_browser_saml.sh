#!/bin/bash
set -Eeuo pipefail
umask 077
origin=${1:?Pass the fixture organization HTTPS origin}
certificate=${2:?Pass the server certificate}
owner=${3:?Pass the existing owner email}
fixture=${4:?Pass the SAML identity provider fixture}
issuer=${5:?Pass the SAML signing fixture executable}
mode=${6:-login}
[[ "$origin" =~ ^https://([a-z0-9.-]+)(:([0-9]+))?$ ]]
host=${BASH_REMATCH[1]}
port=${BASH_REMATCH[3]:-443}
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
trap 'printf "Native SAML fixture failed at line %s\n" "$LINENO" >&2' ERR
request() {
    local expected=$1 path=$2 status
    shift 2
    status=$(curl --silent --show-error --max-time 35 --noproxy '*' --cacert "$certificate" \
        --resolve "$host:$port:127.0.0.1" --dump-header "$scratch/headers" \
        --output "$scratch/body" --write-out '%{http_code}' "$@" "$origin$path")
    if [ "$status" != "$expected" ]; then
        printf 'Expected HTTP %s, received %s for %s\n' "$expected" "$status" "$path" >&2
        return 1
    fi
}
new_flow() {
    request 302 "${1:-/accounts/login/social/saml/fixture}" --cookie-jar "$scratch/flow" \
        --get --data-urlencode 'next=/#channels'
    grep -qi '^set-cookie: __Host-zulip-saml=.*Secure.*HttpOnly.*SameSite=None' "$scratch/headers"
    location=$(awk 'tolower($1)=="location:" {sub(/\r$/, "", $2); print $2}' "$scratch/headers")
    [[ "$location" == 'https://saml-provider.example.test/sso?'* ]]
    relay=$(tr '&' '\n' <<<"${location#*\?}" | sed -n 's/^RelayState=//p')
    [[ "$relay" =~ ^[a-zA-Z0-9]{32}$ ]]
}
callback() {
    local expected=$1
    shift
    request "$expected" /complete/saml/ --data-urlencode "RelayState=$relay" \
        --data-urlencode "SAMLResponse@$scratch/assertion" "$@"
}
request 200 /saml/metadata.xml
grep -qi '^content-type: application/samlmetadata+xml' "$scratch/headers"
cp "$scratch/body" "$scratch/sp.xml"
request 200 /login/
grep -Fq 'href="/accounts/login/social/saml/fixture"' "$scratch/body"
new_flow
"$issuer" "$fixture" "$scratch/sp.xml" "$location" "$owner" >"$scratch/assertion"
callback 400
callback 302 --cookie "$scratch/flow" --cookie-jar "$scratch/auth"
grep -Fqi "Location: $origin/#channels" "$scratch/headers"
grep -qi '^cache-control: no-store' "$scratch/headers"
request 200 /json/users/me --cookie "$scratch/auth"
account=$(jq -er --arg owner "$owner" 'select(.delivery_email==$owner) | .user_id' "$scratch/body")
alias=$(jq -er '.email' "$scratch/body")
callback 400 --cookie "$scratch/flow"
new_flow
"$issuer" "$fixture" "$scratch/sp.xml" "$location" unused-saml-fixture@example.test unused-subject >"$scratch/assertion"
callback 403 --cookie "$scratch/flow"
new_flow
"$issuer" "$fixture" "$scratch/sp.xml" "$location" new-saml-fixture@example.test >"$scratch/assertion"
callback 302 --cookie "$scratch/flow" --cookie-jar "$scratch/auth"
request 200 /json/users/me --cookie "$scratch/auth"
jq -e --argjson account "$account" --arg alias "$alias" --arg owner "$owner" '
    .user_id==$account and .delivery_email=="new-saml-fixture@example.test"
        and .email==(if $alias==$owner then "new-saml-fixture@example.test" else $alias end)
' "$scratch/body" >/dev/null
new_flow
"$issuer" "$fixture" "$scratch/sp.xml" "$location" new-saml-fixture@example.test different-subject >"$scratch/assertion"
callback 403 --cookie "$scratch/flow"
new_flow
"$issuer" "$fixture" "$scratch/sp.xml" "$location" "$owner" >"$scratch/assertion"
callback 302 --cookie "$scratch/flow" --cookie-jar "$scratch/auth"
request 200 /json/users/me --cookie "$scratch/auth"
jq -e --argjson account "$account" --arg owner "$owner" --arg alias "$alias" '
    .user_id==$account and .delivery_email==$owner and .email==$alias
' "$scratch/body" >/dev/null
printf 'Native SAML kept the linked account and synchronized its email across repeated sign-ins.\n'

if [ "$mode" = signup ]; then
    register=/accounts/register/social/saml/fixture
    new_email=saml-signup@example.test
    request 200 /register/
    grep -Fq "href=\"$register\"" "$scratch/body"
    new_flow "$register"
    "$issuer" "$fixture" "$scratch/sp.xml" "$location" "$new_email" saml-signup-subject "Initial SAML Name" >"$scratch/assertion"
    callback 302 --cookie "$scratch/flow" --cookie-jar "$scratch/initial-signup"
    grep -Fqi 'Location: /accounts/finish-registration/' "$scratch/headers"
    new_flow "$register"
    expected_name='SAML & Verified Member'
    "$issuer" "$fixture" "$scratch/sp.xml" "$location" "$new_email" saml-signup-subject "$expected_name" >"$scratch/assertion"
    callback 302 --cookie "$scratch/flow" --cookie-jar "$scratch/signup"
    request 400 /accounts/finish-registration/ --cookie "$scratch/initial-signup"
    request 200 /accounts/finish-registration/ --cookie "$scratch/signup" --cookie-jar "$scratch/signup"
    ! grep -Fq 'type="password"' "$scratch/body"
    ! grep -Fq 'name="full_name"' "$scratch/body"
    grep -Fq 'SAML &amp; Verified Member' "$scratch/body"
    token=$(sed -n 's/.*name="csrfmiddlewaretoken" value="\([A-Za-z0-9]*\)".*/\1/p' "$scratch/body")
    test "${#token}" = 64
    request 302 /accounts/finish-registration/ --cookie "$scratch/signup" --cookie-jar "$scratch/created" \
        --header "Origin: $origin" --data-urlencode "csrfmiddlewaretoken=$token" \
        --data-urlencode 'full_name=An unverified replacement'
    grep -Fqi "Location: $origin/#channels" "$scratch/headers"
    request 200 /json/users/me --cookie "$scratch/created"
    id=$(jq -er --arg email "$new_email" --arg name "$expected_name" \
        'select(.delivery_email==$email and .full_name==$name) | .user_id' "$scratch/body")
    test "$id" != "$account"
    request 400 /accounts/finish-registration/ --cookie "$scratch/signup"
    new_flow
    "$issuer" "$fixture" "$scratch/sp.xml" "$location" "$new_email" saml-signup-subject >"$scratch/assertion"
    callback 302 --cookie "$scratch/flow" --cookie-jar "$scratch/created"
    request 200 /json/users/me --cookie "$scratch/created"
    jq -e --argjson id "$id" '.user_id==$id' "$scratch/body" >/dev/null
    printf 'SAML registration used the latest asserted name, created a passwordless account, and consumed its checkpoint.\n'
fi

# A provider configured for one organization must not advertise registration elsewhere.
if [ "$#" -ge 7 ]; then
    other_host=$7
    denied=$(curl --silent --show-error --max-time 20 --noproxy '*' --cacert "$certificate" \
        --resolve "$other_host:$port:127.0.0.1" --output /dev/null --write-out '%{http_code}' \
        "https://$other_host:$port/register/")
    test "$denied" = 404
fi
