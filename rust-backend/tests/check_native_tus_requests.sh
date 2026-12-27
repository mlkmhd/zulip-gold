#!/bin/bash
set -Eeuo pipefail
umask 077

source "$(dirname -- "${BASH_SOURCE[0]}")/native_http_requests.sh"
origin=${1:?Pass the HTTPS organization origin}
certificate=${2:?Pass the trusted server certificate}
email=${3:?Pass the disposable owner email}
password_file=${4:?Pass the disposable password file}
other_account_auth=${5:-}
[[ $origin =~ ^https://([a-z0-9.-]+):([0-9]+)$ ]]
address=${BASH_REMATCH[1]}:${BASH_REMATCH[2]}:127.0.0.1
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
trap 'printf "Tus HTTPS check failed at line %s\n" "$LINENO" >&2' ERR

request() {
    local expected=$1 uri=$2 status
    shift 2
    status=$(native_test_request "$scratch/headers" "$scratch/body" \
        --silent --show-error --max-time 35 --noproxy '*' --cacert "$certificate" \
        --resolve "$address" "$@" "$origin$uri") || return
    if [ "$status" != "$expected" ]; then
        printf 'Expected HTTP %s, received %s for %s\n' "$expected" "$status" "$uri" >&2
        return 1
    fi
}

header() {
    awk -v name="$1" 'tolower($1) == tolower(name ":") {sub(/\r$/, ""); print $2}' "$scratch/headers"
}

printf '%s' "$(cat "$password_file")" > "$scratch/login-password"
request 200 /api/v1/fetch_api_key --data-urlencode "username=$email" \
    --data-urlencode "password@$scratch/login-password" --data-urlencode client=NativeTusCheck
jq -er --arg email "$email" '
    select(.email == $email and (.api_key | test("^[A-Za-z0-9]{32}$")))
    | "user = \"" + .email + ":" + .api_key + "\""
' "$scratch/body" >"$scratch/auth"
auth=(--config "$scratch/auth")
tus=(-H 'Tus-Resumable: 1.0.0')
patch=(-X PATCH -H 'Content-Type: application/offset+octet-stream')
filename=$(printf '%s' 'native resume آزمایش.txt' | base64 -w 0)
mime=$(printf '%s' 'text/plain' | base64 -w 0)
printf 'First chunk\n' >"$scratch/first"
printf 'Second chunk\n' >"$scratch/second"
cat "$scratch/first" "$scratch/second" >"$scratch/complete"
first_size=$(wc -c <"$scratch/first")
size=$(wc -c <"$scratch/complete")

request 404 /_zulip_rust/tus-hook "${auth[@]}" -X POST
request 401 /api/v1/tus/ "${tus[@]}" -X POST -H "Upload-Length: $size"
request 201 /api/v1/tus/ "${auth[@]}" "${tus[@]}" -X POST \
    -H "Upload-Length: $size" -H "Upload-Metadata: filename $filename,filetype $mime"
upload=$(header Location)
[[ $upload == "$origin/api/v1/tus/"* ]]
resource=${upload#"$origin"}
request 401 "$resource" "${tus[@]}" "${patch[@]}" -H 'Upload-Offset: 0' --data-binary "@$scratch/first"
request 204 "$resource" "${auth[@]}" "${tus[@]}" "${patch[@]}" -H 'Upload-Offset: 0' --data-binary "@$scratch/first"
test "$(header Upload-Offset)" = "$first_size"
request 200 "$resource" "${auth[@]}" "${tus[@]}" --head
test "$(header Upload-Offset)" = "$first_size"
request 409 "$resource" "${auth[@]}" "${tus[@]}" "${patch[@]}" -H 'Upload-Offset: 0' --data-binary "@$scratch/second"
request 200 "$resource" "${auth[@]}" "${tus[@]}" "${patch[@]}" \
    -H "Upload-Offset: $first_size" --data-binary "@$scratch/second"
test "$(header Upload-Offset)" = "$size"
path=$(jq -er 'select(.filename == "native resume آزمایش.txt") | .url | select(startswith("/user_uploads/"))' "$scratch/body")
request 401 "$path"
request 200 "/api/v1$path" "${auth[@]}"
signed=$(jq -er '.url | select(startswith("/user_uploads/temporary/"))' "$scratch/body")
request 200 "$signed"
cmp "$scratch/body" "$scratch/complete"
request 404 "/api/v1${path%/*}/not-found.txt" "${auth[@]}"
jq -e '.result == "error"' "$scratch/body" >/dev/null
if [ -n "$other_account_auth" ]; then
    request 403 "/api/v1$path" --config "$other_account_auth"
    jq -e '.result == "error"' "$scratch/body" >/dev/null
fi

request 201 /api/v1/tus/ "${auth[@]}" "${tus[@]}" -X POST \
    -H "Upload-Length: $size" -H "Upload-Metadata: filename $filename,filetype $mime"
pending=$(header Location)
[[ $pending == "$origin/api/v1/tus/"* ]]
pending=${pending#"$origin"}
request 204 "$pending" "${auth[@]}" "${tus[@]}" -X DELETE
request 404 "$pending" "${auth[@]}" "${tus[@]}" --head
echo 'Native Tus creation, authenticated resume, finalized bytes, and cancellation passed over HTTPS.'
