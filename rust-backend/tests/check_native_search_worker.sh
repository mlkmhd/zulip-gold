#!/bin/bash
# Use only with a disposable native Compose installation.
set -Eeuo pipefail
umask 077

source "$(dirname -- "${BASH_SOURCE[0]}")/native_http_requests.sh"

origin=${1:?Pass the HTTPS organization origin}
certificate=${2:?Pass the trusted server certificate or CA bundle}
owner=${3:?Pass the disposable owner email}
password_file=${4:?Pass the disposable password file}
if [[ ! $origin =~ ^https://([a-z0-9.-]+)(:([0-9]+))?$ ]]; then
    echo "Expected a canonical HTTPS origin" >&2
    exit 1
fi
host=${BASH_REMATCH[1]}
port=${BASH_REMATCH[3]:-443}
scratch=$(mktemp -d)
restart=no
cleanup() {
    if [ "$restart" = yes ]; then
        docker compose start search-worker >&2 || true
    fi
    rm -rf -- "$scratch"
}
trap cleanup EXIT
trap 'printf "Native search worker check failed at line %s\n" "$LINENO" >&2' ERR

request() {
    local path=$1 status
    shift
    status=$(native_test_request "$scratch/headers" "$scratch/body.json" \
        --silent --show-error --max-time 35 --noproxy '*' \
        --cacert "$certificate" --resolve "$host:$port:127.0.0.1" "$@" "$origin$path") || return
    if [[ $status != 2* ]]; then
        printf 'HTTP %s from %s\n' "$status" "$path" >&2
        return 1
    fi
}

send() {
    request /api/v1/messages --config "$scratch/auth" --data-urlencode type=channel \
        --data-urlencode to=general --data-urlencode 'topic=Native continuous search' \
        --data-urlencode "content=Continuous search worker message $1 ${scratch##*.}"
    jq -er 'select(.result == "success") | .id | numbers' "$scratch/body.json"
}

query() {
    docker compose exec -T database sh -ec '
        export PGPASSWORD=$(cat /run/secrets/database_password)
        exec psql -XAt -w -U postgres -d zulip --set=ON_ERROR_STOP=1 "$@"
    ' sh "$@"
}

wait_index() {
    local found
    for _attempt in {1..8}; do
        found=$(
            query --set=message="$1" <<'SQL'
SELECT COALESCE(search_tsvector @@ to_tsquery('zulip.english_us_search', 'continuous & message'), false)
  AND NOT EXISTS (SELECT FROM zulip.fts_update_log WHERE message_id = m.id)
FROM zulip.zerver_message m WHERE m.id = :'message'::integer;
SQL
        )
        if [ "$found" = t ]; then
            return
        fi
        sleep 0.5
    done
    printf 'Message %s was not indexed\n' "$1" >&2
    return 1
}

printf '%s' "$(cat "$password_file")" > "$scratch/login-password"
request /api/v1/fetch_api_key --data-urlencode "username=$owner" \
    --data-urlencode "password@$scratch/login-password" --data-urlencode client=NativeSearchCheck
jq -er --arg owner "$owner" '
    select(.email == $owner and (.api_key | test("^[A-Za-z0-9]{32}$")))
    | "user = \"" + .email + ":" + .api_key + "\""
' "$scratch/body.json" >"$scratch/auth"

docker compose up -d --wait search-worker
wait_index "$(send live)"
docker compose stop search-worker
restart=yes
pending=$(send backlog)
query --set=message="$pending" <<'SQL' | grep -Fx t
SELECT search_tsvector IS NULL
  AND EXISTS (SELECT FROM zulip.fts_update_log WHERE message_id = m.id)
FROM zulip.zerver_message m WHERE m.id = :'message'::integer;
SQL
docker compose up -d --wait search-worker
restart=no
wait_index "$pending"
echo "Native search worker indexed a live HTTPS message and drained the backlog on restart."
