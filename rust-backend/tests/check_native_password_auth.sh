#!/bin/bash
# Use a disposable account on the native Compose password-auth profile.
set -Eeuo pipefail

base_url=${1:?Pass the listener URL}
host=${2:?Pass the organization Host header}
owner=${3:?Pass the disposable owner email}
password_file=${4:?Pass the disposable password file}
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
trap 'printf "Password authentication check failed at line %s\n" "$LINENO" >&2' ERR

expect_status() {
    if [ "$1" != "$2" ]; then
        printf 'Expected HTTP %s, received %s\n' "$2" "$1" >&2
        return 1
    fi
}

password_request() {
    curl --silent --show-error --max-time 10 --output "$scratch/$1.json" \
        --dump-header "$scratch/$1.headers" --write-out '%{http_code}' \
        --header "Host: $host" --data-urlencode "username=$2" \
        --data-urlencode "client=NativePasswordCheck" --data-urlencode 'password@-' \
        "$base_url/api/v1/fetch_api_key"
}

reject_password() {
    status=$(printf '%s' 'incorrect disposable password' | password_request "$1" "$2")
    expect_status "$status" 401
    jq -e '.code == "AUTHENTICATION_FAILED" and (has("api_key") | not)' "$scratch/$1.json" >/dev/null
}

reject_password unknown "unknown-${scratch##*.}@example.invalid"
reject_password wrong "$owner"
cmp "$scratch/wrong.json" "$scratch/unknown.json"
status=$(curl --silent --show-error --max-time 10 --output "$scratch/malformed.json" \
    --dump-header "$scratch/malformed.headers" --write-out '%{http_code}' \
    --header "Host: $host" --data-urlencode "username=$owner" "$base_url/api/v1/fetch_api_key")
expect_status "$status" 400
jq -e '.code == "BAD_REQUEST" and (has("api_key") | not)' "$scratch/malformed.json" >/dev/null

status=$(printf '%s' "$(cat "$password_file")" | password_request success "$owner")
expect_status "$status" 200
key=$(jq -er '.api_key | select(test("^[A-Za-z0-9]{32}$"))' "$scratch/success.json")
jq -e --arg email "$owner" '.result == "success" and .email == $email and .user_id > 0' \
    "$scratch/success.json" >/dev/null

status=$(printf 'user = "%s:%s"\n' "$owner" "$key" \
    | curl --silent --show-error --max-time 10 --config - --header "Host: $host" \
        --output "$scratch/alert-words.json" --write-out '%{http_code}' \
        "$base_url/api/v1/users/me/alert_words")
expect_status "$status" 200
jq -e '.result == "success" and (.alert_words | type == "array")' "$scratch/alert-words.json" >/dev/null
unset key

# Success clears the first failed attempt. Case variations share the same quota.
for attempt in 1 2 3 4 5; do
    if ((attempt % 2)); then username=${owner^^}; else username=$owner; fi
    reject_password retry "$username"
done
status=$(printf '%s' 'incorrect disposable password' | password_request limited "$owner")
expect_status "$status" 429
jq -e '.result == "error" and (has("api_key") | not)' "$scratch/limited.json" >/dev/null
grep -qi '^retry-after:' "$scratch/limited.headers"
if grep -qi '^x-accel-redirect:' "$scratch"/*.headers; then
    echo "Unexpected upstream redirect in password authentication" >&2
    exit 1
fi

echo "Native password exchange accepted valid credentials, rejected invalid credentials, and enforced the shared username quota."
