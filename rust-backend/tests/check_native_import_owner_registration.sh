#!/bin/bash
# Exercise the imported organization owner's native signup on a disposable site.
set -Eeuo pipefail
umask 077
source "$(dirname -- "${BASH_SOURCE[0]}")/native_http_requests.sh"

origin=${1:?Pass the imported HTTPS organization origin}
certificate=${2:?Pass the trusted server certificate}
email=${3:?Pass the verified owner email address}
activation_key_file=${4:?Pass a file containing the active confirmation key}
unlinked_key_file=${5:?Pass a file containing an unlinked importer confirmation key}
if [[ ! $origin =~ ^https://([a-z0-9.-]+)(:([0-9]+))?$ ]]; then
    echo 'Expected a canonical HTTPS origin' >&2
    exit 1
fi
host=${BASH_REMATCH[1]}
port=${BASH_REMATCH[3]:-443}
scratch=$(mktemp -d)
trap 'rm -r -- "$scratch"' EXIT
trap 'printf "Native import owner registration failed at line %s\n" "$LINENO" >&2' ERR
jar="$scratch/cookies"
touch "$jar"

request() {
    local expected=$1 actual
    shift
    actual=$(native_test_request "$scratch/headers" "$scratch/body" \
        --silent --show-error --max-time 30 --noproxy '*' --cacert "$certificate" \
        --resolve "$host:$port:127.0.0.1" --cookie "$jar" --cookie-jar "$jar" "$@")
    if [ "$actual" != "$expected" ]; then
        printf 'Expected HTTP %s, received %s\n' "$expected" "$actual" >&2
        return 1
    fi
}

confirmation_url() {
    local key
    key=$(cat "$1")
    [[ "$key" =~ ^[a-z2-7]{24}$ ]]
    printf 'url = "%s/accounts/do_confirm/%s"\n' "$origin" "$key"
}

confirmation_url "$activation_key_file" >"$scratch/link"
confirmation_url "$unlinked_key_file" >"$scratch/unlinked"
request 404 --config "$scratch/unlinked"
request 302 --config "$scratch/link"
grep -qiE $'^location: /accounts/finish-registration/\r?$' "$scratch/headers"
request 200 "$origin/accounts/finish-registration/"
csrf=$(sed -n 's/.*name="csrfmiddlewaretoken" value="\([A-Za-z0-9]\{64\}\)".*/\1/p' "$scratch/body")
test "${#csrf}" -eq 64
printf '%s' "$(openssl rand -hex 24)" >"$scratch/password"
request 403 -H 'Origin: https://untrusted.invalid' --data-urlencode "csrfmiddlewaretoken=$csrf" \
    --data-urlencode 'full_name=Imported Fixture Owner' --data-urlencode "password@$scratch/password" \
    "$origin/accounts/finish-registration/"
request 400 -H "Origin: $origin" --data-urlencode "csrfmiddlewaretoken=$csrf" \
    --data-urlencode 'full_name=Imported Fixture Owner' --data-urlencode password=weak \
    "$origin/accounts/finish-registration/"
pids=()
for attempt in 1 2; do
    (
        attempt_jar="$scratch/cookies-$attempt"
        cp "$jar" "$attempt_jar"
        native_test_request "$scratch/headers-$attempt" "$scratch/body-$attempt" \
            --silent --show-error --max-time 30 --noproxy '*' --cacert "$certificate" \
            --resolve "$host:$port:127.0.0.1" --cookie "$attempt_jar" --cookie-jar "$attempt_jar" \
            -H "Origin: $origin" --data-urlencode "csrfmiddlewaretoken=$csrf" \
            --data-urlencode 'full_name=Imported Fixture Owner' --data-urlencode "password@$scratch/password" \
            "$origin/accounts/finish-registration/" >"$scratch/status-$attempt"
    ) &
    pids+=("$!")
done
for pid in "${pids[@]}"; do wait "$pid"; done
successful=0
for attempt in 1 2; do
    case "$(cat "$scratch/status-$attempt")" in
        302) successful=$((successful+1)); jar="$scratch/cookies-$attempt" ;;
        400|404) ;;
        *) printf 'Unexpected registration response for request %s\n' "$attempt" >&2; exit 1 ;;
    esac
done
test "$successful" -eq 1
grep -qiE $'^location: /\r?$' "$scratch/headers-${jar##*-}"
request 200 "$origin/json/users/me"
jq -e --arg email "$email" '.delivery_email == $email and .full_name == "Imported Fixture Owner" and .role == 100' \
    "$scratch/body" >/dev/null
request 404 --config "$scratch/link"
printf 'The verified import owner registered with the owner role and the confirmation was consumed.\n'
