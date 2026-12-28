# Sourced by the native Compose fixture with an installed HTTPS listener.
(
    set -Eeuo pipefail
    request() {
        local expected=$1 path=$2 status
        shift 2
        status=$(native_test_request "$scratch/subdomain-headers" "$scratch/subdomain-body" \
            "${permalink_transport[@]}" "$@" "$ZULIP_NATIVE_BROWSER_ORIGIN/$path")
        test "$status" = "$expected"
    }
    for alias in api/v1 json; do
        path="$alias/realm/subdomain"
        request 200 "$path/native-unused-fixture" --cookie 'public-page-fixture=1'
        jq -e '.result == "success" and .msg == "available"' "$scratch/subdomain-body" >/dev/null
        request 200 "$path/streams"
        jq -e '.msg == "Subdomain reserved. Please choose a different one."' "$scratch/subdomain-body" >/dev/null
        request 200 "$path/zulipinternal"
        jq -e '.msg == "Subdomain is already in use. Please choose a different one."' "$scratch/subdomain-body" >/dev/null
        request 200 "$path/bad_slug"
        jq -e '.msg == "Subdomain can only have lowercase letters, numbers, and '\''-'\''s."' \
            "$scratch/subdomain-body" >/dev/null
        request 200 "$path/native-unused-fixture" --head --cookie 'django_language=fr'
        grep -iq '^content-language: fr' "$scratch/subdomain-headers"
        request 405 "$path/native-unused-fixture" --request POST
        grep -iq '^allow: GET, HEAD' "$scratch/subdomain-headers"
        request 400 "$path/native-unused-fixture" --header 'Host: incorrect.test'
    done
    printf 'Native HTTPS subdomain checks recognized reserved, occupied, invalid and available names on both aliases.\n'
)
