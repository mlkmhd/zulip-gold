#!/bin/bash
# Replay SCIM reads over HTTPS against a disposable native organization.
set -Eeuo pipefail
umask 077

origin=${1:?Pass the HTTPS organization origin}
certificate=${2:?Pass the disposable TLS certificate}
owner=${3:?Pass the disposable owner email}
token_file=${4:?Pass the disposable SCIM token file}
provision_email=${5:-}
exercise_lifecycle=${6:-no}
authority=${origin#https://}
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
trap 'printf "SCIM check failed at line %s\n" "$LINENO" >&2' ERR

printf 'header = "Authorization: Bearer %s"\n' "$(cat "$token_file")" >"$scratch/auth"
request() {
    curl --silent --show-error --max-time 10 --noproxy '*' \
        --cacert "$certificate" --resolve "$authority:127.0.0.1" \
        --dump-header "$scratch/headers" --output "$scratch/body" --write-out '%{http_code}' "$@"
}
expect_status() {
    if [ "$1" != "$2" ]; then
        printf 'Expected HTTP %s, received %s\n' "$2" "$1" >&2
        return 1
    fi
}

users="$origin/scim/v2/Users"
expect_status "$(request "$users")" 401
grep -Fqi 'www-authenticate: Basic realm="django-scim2"' "$scratch/headers"
expect_status "$(request -H 'Authorization: Bearer wrong-token' "$users")" 401
expect_status "$(request --config "$scratch/auth" -H "Host: other.$authority" "$users")" 401

expect_status "$(request --config "$scratch/auth" --get --data-urlencode "filter=userName eq \"$owner\"" "$users")" 200
id=$(jq -er --arg owner "$owner" '
    select(.totalResults == 1 and .Resources[0].userName == $owner) | .Resources[0].id
' "$scratch/body")
expect_status "$(request --config "$scratch/auth" "$users/$id")" 200
jq -e --arg owner "$owner" '.userName == $owner and .active == true' "$scratch/body" >/dev/null
expect_status "$(request --config "$scratch/auth" "$users/2147483647")" 404
expect_status "$(request --config "$scratch/auth" "$origin/scim/v2/Groups?count=1")" 200
jq -e '.startIndex == 1 and (.Resources | length <= 1)' "$scratch/body" >/dev/null

search=$(jq -cn --arg owner "$owner" '{
    schemas: ["urn:ietf:params:scim:api:messages:2.0:SearchRequest"],
    filter: ("userName eq \"" + $owner + "\"")
}')
expect_status "$(request --config "$scratch/auth" -H 'Content-Type: application/scim+json' \
    --data "$search" "$users/.search")" 200
jq -e --arg owner "$owner" '.totalResults == 1 and .Resources[0].userName == $owner' \
    "$scratch/body" >/dev/null

if [ -z "$provision_email" ]; then
    expect_status "$(request --config "$scratch/auth" -H 'Content-Type: application/scim+json' \
        --data '{}' "$users")" 405
fi
expect_status "$(request --config "$scratch/auth" -X OPTIONS "$users")" 405
grep -qi '^allow: GET, POST, PUT, PATCH, DELETE' "$scratch/headers"
expect_status "$(request --config "$scratch/auth" "$origin/scim/v2/ServiceProviderConfig")" 501
if grep -qi '^x-accel-redirect:' "$scratch/headers"; then
    echo 'Unexpected upstream redirect in SCIM response.' >&2
    exit 1
fi
echo 'Native HTTPS served SCIM user and group reads and enforced the organization and bearer token.'

if [ -n "$provision_email" ]; then
    account=$(jq -cn --arg email "$provision_email" '{
        schemas: ["urn:ietf:params:scim:schemas:core:2.0:User"],
        userName: $email,
        name: {givenName: "SCIM", familyName: "Fixture"},
        active: true
    }')
    account_form=(-H 'Content-Type: application/scim+json' --data "$account" "$users")
    expect_status "$(request "${account_form[@]}")" 401
    expect_status "$(request --config "$scratch/auth" "${account_form[@]}")" 201
    provisioned_id=$(jq -er --arg email "$provision_email" '
        select(.userName == $email and .displayName == "SCIM Fixture" and .active) | .id
    ' "$scratch/body")
    expect_status "$(request --config "$scratch/auth" "${account_form[@]}")" 409
    expect_status "$(request --config "$scratch/auth" "$users/$provisioned_id")" 200
    jq -e --arg email "$provision_email" '.userName == $email and .active' "$scratch/body" >/dev/null
    printf 'Native SCIM created the requested account and rejected duplicate provisioning.\n'
fi

if [ "$exercise_lifecycle" = yes ]; then
    for active in false true; do
        transition=$(jq -cn --argjson active "$active" '{
            schemas: ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
            Operations: [{op: "replace", path: "active", value: $active}]
        }')
        expect_status "$(request --config "$scratch/auth" -H 'Content-Type: application/scim+json' \
            --request PATCH --data "$transition" "$users/$provisioned_id")" 200
        jq -e --arg email "$provision_email" --argjson active "$active" \
            '.userName == $email and .active == $active' "$scratch/body" >/dev/null
        expect_status "$(request --config "$scratch/auth" "$users/$provisioned_id")" 200
        jq -e --argjson active "$active" '.active == $active' "$scratch/body" >/dev/null
    done
    echo 'Native SCIM deactivated and reactivated the provisioned account.'
fi
