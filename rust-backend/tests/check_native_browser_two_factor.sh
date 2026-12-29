# Source with the native password-login fixture and its PostgreSQL query helper.
(
    set -Eeuo pipefail
    trap 'printf "Native two-factor fixture failed at line %s\n" "$LINENO" >&2' ERR
    fixture=$(mktemp -d "$scratch/two-factor.XXXXXXXX")
    printf '%s' "$(cat "$password")" >"$fixture/password"
    code=$(openssl rand -hex 8)
    key=$(openssl rand -hex 20)
    devices=$(query --set=owner="$owner" --set=key="$key" <<'SQL'
WITH enrolled AS (
    SELECT id FROM zulip.zerver_userprofile WHERE delivery_email=:'owner' AND role=100
), authenticator AS (
    INSERT INTO zulip.otp_totp_totpdevice
        (name,confirmed,user_id,key,step,t0,digits,tolerance,drift,last_t,
         throttling_failure_count,created_at)
    SELECT 'default',true,id,:'key',30,0,6,1,0,-1,0,clock_timestamp() FROM enrolled
    RETURNING id
), backup AS (
    INSERT INTO zulip.otp_static_staticdevice
        (name,confirmed,user_id,throttling_failure_count,created_at)
    SELECT 'backup',true,id,0,clock_timestamp() FROM enrolled
    RETURNING id
)
SELECT authenticator.id,backup.id FROM authenticator,backup;
SQL
    )
    IFS='|' read -r authenticator device <<<"$devices"
    test -n "$authenticator"
    test -n "$device"
    cleanup_device() {
        query --set=device="$device" --set=authenticator="$authenticator" <<'SQL'
BEGIN;
DELETE FROM zulip.otp_static_statictoken WHERE device_id=:device;
DELETE FROM zulip.otp_static_staticdevice WHERE id=:device;
DELETE FROM zulip.otp_totp_totpdevice WHERE id=:authenticator;
COMMIT;
SQL
    }
    trap cleanup_device EXIT
    query --set=device="$device" --set=code="$code" <<'SQL'
INSERT INTO zulip.otp_static_statictoken (device_id,token) VALUES (:device,:'code');
SQL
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
    login() {
        local expected=$1 jar=$2 token=$3
        shift 3
        test "${#token}" = 64
        request "$expected" /accounts/login/ "$jar" --header "Origin: $ZULIP_NATIVE_BROWSER_ORIGIN" \
            --data-urlencode "csrfmiddlewaretoken=$token" --data-urlencode "username=$owner" \
            --data-urlencode "password@$fixture/password" --data-urlencode 'next=/#channels' "$@"
    }
    session_cookie='^set-cookie: __Host-zulip-session='
    request 200 /login/ "$fixture/initial"
    login 200 "$fixture/initial" "$(csrf)"
    grep -Fq 'name="otp_token"' "$fixture/body"
    ! grep -qi "$session_cookie" "$fixture/headers"

    counter=$(( $(date +%s) / 30 ))
    counter_hex=$(printf '%016x' "$counter")
    for (( i=0; i<16; i+=2 )); do
        printf '%b' "\x${counter_hex:i:2}"
    done | openssl dgst -sha1 -mac HMAC -macopt "hexkey:$key" -binary >"$fixture/tag"
    read -ra tag <<<"$(od -An -v -tu1 -w20 "$fixture/tag")"
    offset=$((tag[19] & 15))
    truncated=$(( (tag[offset] & 127) << 24 | tag[offset+1] << 16 | tag[offset+2] << 8 | tag[offset+3] ))
    printf '%06d' "$((truncated % 1000000))" >"$fixture/authenticator-code"
    login 302 "$fixture/initial" "$(csrf)" --data-urlencode "otp_token@$fixture/authenticator-code"
    grep -Fqi 'Location: /#channels' "$fixture/headers"
    grep -qi "$session_cookie" "$fixture/headers"
    request 200 /json/users/me "$fixture/initial"
    jq -e '.user_id | numbers' "$fixture/body" >/dev/null

    request 200 /login/ "$fixture/replay"
    login 401 "$fixture/replay" "$(csrf)" --data-urlencode "otp_token@$fixture/authenticator-code"
    ! grep -qi "$session_cookie" "$fixture/headers"
    test "$(query --set=authenticator="$authenticator" --set=counter="$counter" <<'SQL'
SELECT (last_t=:counter AND last_used_at IS NOT NULL) FROM zulip.otp_totp_totpdevice
WHERE id=:authenticator;
SQL
)" = t

    query --set=device="$device" <<'SQL'
UPDATE zulip.otp_static_staticdevice SET throttling_failure_timestamp=NULL WHERE id=:device;
SQL
    printf '%s' "$code" >"$fixture/backup-code"
    request 200 /login/ "$fixture/backup"
    login 302 "$fixture/backup" "$(csrf)" --data-urlencode "otp_token@$fixture/backup-code"
    grep -qi "$session_cookie" "$fixture/headers"
    request 200 /login/ "$fixture/repeat"
    login 401 "$fixture/repeat" "$(csrf)" --data-urlencode "otp_token@$fixture/backup-code"
    ! grep -qi "$session_cookie" "$fixture/headers"
    test "$(query --set=device="$device" <<'SQL'
SELECT count(*) FROM zulip.otp_static_statictoken WHERE device_id=:device;
SQL
)" = 0
    printf 'Native browser login verified an authenticator and a backup code, and rejected reuse of both.\n'
)
