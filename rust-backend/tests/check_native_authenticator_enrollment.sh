# Source with the native browser fixture and its installed owner.
(
    set -Eeuo pipefail
    trap 'printf "Authenticator enrollment failed at line %s\n" "$LINENO" >&2' ERR
    fixture=$(mktemp -d "$scratch/authenticator-enrollment.XXXXXXXX")
    printf '%s' "$(cat "$password")" >"$fixture/password"
    account=/account/two_factor/
    setup="${account}setup/"
    confirm="${setup}confirm/"
    query --set=owner="$owner" <<'SQL' >"$fixture/initial-account"
SELECT id FROM zulip.zerver_userprofile WHERE delivery_email=:'owner' AND role=100;
SQL
    who=$(cat "$fixture/initial-account")
    test -n "$who"
    cleanup() {
        query --set=who="$who" <<'SQL'
BEGIN;
DELETE FROM zulip.otp_static_statictoken WHERE device_id IN (
    SELECT id FROM zulip.otp_static_staticdevice WHERE user_id=:who
);
DELETE FROM zulip.otp_static_staticdevice WHERE user_id=:who;
DELETE FROM zulip.otp_totp_totpdevice WHERE user_id=:who;
COMMIT;
SQL
    }
    trap cleanup EXIT

    request() {
        local expected=$1 path=$2 jar=$3 status
        shift 3
        status=$(native_test_request "$fixture/headers" "$fixture/body" \
            --silent --show-error --noproxy '*' --max-time 35 --cacert "$certificate" \
            --resolve "$ZULIP_NATIVE_HOST:$ZULIP_NATIVE_HTTPS_PORT:127.0.0.1" \
            --cookie "$jar" --cookie-jar "$jar" "$@" "$ZULIP_NATIVE_BROWSER_ORIGIN$path")
        if [ "$status" != "$expected" ]; then
            printf 'Expected HTTP %s, received %s for %s\n' "$expected" "$status" "$path" >&2
            return 1
        fi
    }
    csrf() {
        sed -n 's/.*name="csrfmiddlewaretoken" value="\([a-zA-Z0-9]*\)".*/\1/p' "$fixture/body"
    }
    request 302 "$account" "$fixture/anonymous"
    request 200 /login/ "$fixture/browser"
    request 302 /accounts/login/ "$fixture/browser" --header "Origin: $ZULIP_NATIVE_BROWSER_ORIGIN" \
        --data-urlencode "csrfmiddlewaretoken=$(csrf)" --data-urlencode "username=$owner" \
        --data-urlencode "password@$fixture/password"
    request 200 "$account" "$fixture/browser"
    request 200 "$setup" "$fixture/browser" --header "Origin: $ZULIP_NATIVE_BROWSER_ORIGIN" \
        --data-urlencode "csrfmiddlewaretoken=$(csrf)"
    grep -Fq '<svg ' "$fixture/body"
    device=$(sed -n 's/.*name="device" value="\([0-9]*\)".*/\1/p' "$fixture/body")
    secret=$(sed -n 's/.*id="authenticator-key">\([A-Z2-7]*\)<.*/\1/p' "$fixture/body")
    key=$(printf '%s' "$secret" | base32 -d | od -An -v -tx1 | tr -d ' \n')
    test "${#key}" = 40
    test "$(query --set=device="$device" --set=who="$who" --set=key="$key" <<'SQL'
SELECT count(*)=1 AND bool_and(NOT confirmed AND key=:'key') FROM zulip.otp_totp_totpdevice
WHERE id=:device AND user_id=:who;
SQL
)" = t

    counter_hex=$(printf '%016x' "$(( $(date +%s) / 30 ))")
    for ((i=0; i<16; i+=2)); do
        printf '%b' "\x${counter_hex:i:2}"
    done | openssl dgst -sha1 -mac HMAC -macopt "hexkey:$key" -binary >"$fixture/tag"
    read -ra tag <<<"$(od -An -v -tu1 -w20 "$fixture/tag")"
    offset=$((tag[19] & 15))
    truncated=$(( (tag[offset] & 127) << 24 | tag[offset+1] << 16 | tag[offset+2] << 8 | tag[offset+3] ))
    printf '%06d' "$((truncated % 1000000))" >"$fixture/code"

    token=$(csrf)
    request 403 "$confirm" "$fixture/browser" --header "Origin: $ZULIP_NATIVE_BROWSER_ORIGIN" \
        --data-urlencode "device=$device" --data-urlencode "otp_token@$fixture/code"
    request 200 "$confirm" "$fixture/browser" --header "Origin: $ZULIP_NATIVE_BROWSER_ORIGIN" \
        --data-urlencode "csrfmiddlewaretoken=$token" --data-urlencode "device=$device" \
        --data-urlencode "otp_token@$fixture/code"
    grep -Fq 'Save these one-time recovery codes' "$fixture/body"
    test "$(query --set=who="$who" --set=device="$device" <<'SQL'
SELECT count(*)=10 AND bool_and(authenticator.confirmed AND backup.confirmed AND authenticator.last_t>=0)
FROM zulip.otp_totp_totpdevice authenticator
JOIN zulip.otp_static_staticdevice backup ON backup.user_id=authenticator.user_id
JOIN zulip.otp_static_statictoken token ON token.device_id=backup.id
WHERE authenticator.id=:device AND authenticator.user_id=:who;
SQL
)" = t
    request 200 "$account" "$fixture/browser"
    grep -Fq 'Two-factor authentication is already enabled' "$fixture/body"
    request 200 /login/ "$fixture/fresh"
    request 200 /accounts/login/ "$fixture/fresh" --header "Origin: $ZULIP_NATIVE_BROWSER_ORIGIN" \
        --data-urlencode "csrfmiddlewaretoken=$(csrf)" --data-urlencode "username=$owner" \
        --data-urlencode "password@$fixture/password"
    grep -Fq 'name="otp_token"' "$fixture/body"
    printf 'Native browser enrolled an authenticator using its setup key, generated recovery codes, and required a factor on the next sign-in.\n'
)
