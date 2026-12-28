#!/bin/bash
# Replay SCIM requests over HTTPS against a disposable native organization.
set -Eeuo pipefail
umask 077

origin=${1:?Pass the HTTPS organization origin}
certificate=${2:?Pass the disposable TLS certificate}
owner=${3:?Pass the disposable owner email}
token_file=${4:?Pass the disposable SCIM token file}
provision_email=${5:-}
exercise_lifecycle=${6:-no}
exercise_groups=${7:-no}
exercise_names=${8:-no}
exercise_roles=${9:-no}
exercise_emails=${10:-no}
exercise_fields=${11:-no}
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

if [ "$exercise_groups" = yes ]; then
    groups="$origin/scim/v2/Groups"
    group_type=(-H 'Content-Type: application/scim+json')
    create_group=$(jq -cn --arg owner_id "$id" '{
        schemas: ["urn:ietf:params:scim:schemas:core:2.0:Group"],
        displayName: "SCIM Fixture Group", members: [{value: $owner_id}]
    }')
    expect_status "$(request "${group_type[@]}" --data "$create_group" "$groups")" 401
    expect_status "$(request --config "$scratch/auth" "${group_type[@]}" --data "$create_group" "$groups")" 201
    group_id=$(jq -er --arg owner_id "$id" '
        select(.displayName == "SCIM Fixture Group" and [.members[].value] == [$owner_id]) | .id
    ' "$scratch/body")
    expect_status "$(request --config "$scratch/auth" "${group_type[@]}" --data "$create_group" "$groups")" 409
    jq -e '.scimType == "uniqueness"' "$scratch/body" >/dev/null

    patch_group=$(jq -cn '{
        schemas: ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
        Operations: [{op: "replace", path: "displayName", value: "Renamed SCIM Fixture Group"},
                     {op: "replace", path: "members", value: []}]
    }')
    expect_status "$(request --config "$scratch/auth" "${group_type[@]}" \
        --request PATCH --data "$patch_group" "$groups/$group_id")" 200
    jq -e '.displayName == "Renamed SCIM Fixture Group" and .members == []' "$scratch/body" >/dev/null

    replace_group=$(jq -c '.displayName = "Replaced SCIM Fixture Group"' <<<"$create_group")
    expect_status "$(request --config "$scratch/auth" "${group_type[@]}" \
        --request PUT --data "$replace_group" "$groups/$group_id")" 200
    expect_status "$(request --config "$scratch/auth" "$groups/$group_id")" 200
    jq -e --arg owner_id "$id" '
        .displayName == "Replaced SCIM Fixture Group" and [.members[].value] == [$owner_id]
    ' "$scratch/body" >/dev/null
    echo 'Native SCIM created, renamed and replaced a group and updated its membership.'
fi

if [ "$exercise_names" = yes ]; then
    name_target=${provisioned_id:-$id}
    rename=$(jq -cn '{
        schemas: ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
        Operations: [{op: "replace", path: "name.formatted", value: "Native SCIM Renamed Fixture"}]
    }')
    expect_status "$(request --config "$scratch/auth" -H 'Content-Type: application/scim+json' \
        --request PATCH --data "$rename" "$users/$name_target")" 200
    jq -e '.displayName == "Native SCIM Renamed Fixture" and .active' "$scratch/body" >/dev/null
    expect_status "$(request --config "$scratch/auth" "$users/$name_target")" 200
    jq -e '.displayName == "Native SCIM Renamed Fixture"' "$scratch/body" >/dev/null
    echo 'Native SCIM updated the account name and returned it on subsequent reads.'
fi

if [ "$exercise_roles" = yes ]; then
    for role in administrator owner; do
        change_role=$(jq -cn --arg role "$role" '{
            schemas: ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
            Operations: [{op: "replace", path: "role", value: $role}]
        }')
        expect_status "$(request --config "$scratch/auth" -H 'Content-Type: application/scim+json' \
            --request PATCH --data "$change_role" "$users/$id")" 200
        jq -e --arg role "$role" '.role == $role and .active' "$scratch/body" >/dev/null
        expect_status "$(request --config "$scratch/auth" "$users/$id")" 200
        jq -e --arg role "$role" '.role == $role' "$scratch/body" >/dev/null
    done
    echo 'Native SCIM updated the account role and returned it on subsequent reads.'
fi

if [ "$exercise_emails" = yes ]; then
    email_payload() {
        jq -cn --arg email "$1" '{
            schemas: ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
            Operations: [{op: "replace", path: "userName", value: $email}]
        }'
    }
    email_patch=(--request PATCH -H 'Content-Type: application/scim+json' "$users/$id")
    replacement=scim-renamed-email@example.test
    expect_status "$(request "${email_patch[@]}" --data "$(email_payload "$replacement")")" 401
    if [ -n "$provision_email" ]; then
        expect_status "$(request --config "$scratch/auth" "${email_patch[@]}" \
            --data "$(email_payload "$provision_email")")" 409
        jq -e '.scimType == "uniqueness"' "$scratch/body" >/dev/null
    fi
    for email in "$replacement" "$owner"; do
        expect_status "$(request --config "$scratch/auth" "${email_patch[@]}" --data "$(email_payload "$email")")" 200
        jq -e --arg email "$email" '.userName == $email and .active' "$scratch/body" >/dev/null
        expect_status "$(request --config "$scratch/auth" "$users/$id")" 200
        jq -e --arg email "$email" '.userName == $email' "$scratch/body" >/dev/null
    done
    echo 'Native SCIM updated the account email and returned it on subsequent reads.'
fi

if [ "$exercise_fields" = yes ]; then
    for department in 'Native Platform Fixture' 'Native Engineering Fixture'; do
        field_change=$(jq -cn --arg department "$department" '{
            schemas: ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
            Operations: [{op: "replace", path: "department", value: $department}]
        }')
        expect_status "$(request --config "$scratch/auth" -H 'Content-Type: application/scim+json' \
            --request PATCH --data "$field_change" "$users/$id")" 200
        jq -e --arg department "$department" '.department == $department and .active' "$scratch/body" >/dev/null
    done
    expect_status "$(request --config "$scratch/auth" "$users/$id")" 200
    jq -e '.department == "Native Engineering Fixture"' "$scratch/body" >/dev/null
    echo 'Native SCIM stored and returned the mapped custom profile field.'
fi
