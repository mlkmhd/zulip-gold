# Source with the native browser fixture and its installed owner.
(
    set -Eeuo pipefail
    trap 'printf "Authenticator management fixture failed at line %s\n" "$LINENO" >&2' ERR
    fixture=$(mktemp -d "$scratch/authenticator-management.XXXXXXXX")
    printf '%s' "$(cat "$password")" >"$fixture/password"
    account=/account/two_factor/
    backup="${account}backup/tokens/"
    disable="${account}disable/"
    who=$(query --set=owner="$owner" <<'SQL'
SELECT id FROM zulip.zerver_userprofile WHERE delivery_email=:'owner' AND role=100;
SQL
    )
    for index in 1 2 3; do
        openssl rand -hex 8 | tr -d '\n' >"$fixture/old-$index"
    done
    query --set=who="$who" --set=first="$(cat "$fixture/old-1")" \
        --set=second="$(cat "$fixture/old-2")" --set=third="$(cat "$fixture/old-3")" <<'SQL'
WITH device AS (
    INSERT INTO zulip.otp_static_staticdevice (name,confirmed,user_id,throttling_failure_count,created_at)
    VALUES ('backup',true,:who,0,statement_timestamp()) RETURNING id
)
INSERT INTO zulip.otp_static_statictoken (device_id,token)
SELECT device.id, codes.token FROM device CROSS JOIN (VALUES (:'first'), (:'second'), (:'third')) AS codes(token);
SQL
    cleanup() {
        query --set=who="$who" <<'SQL'
BEGIN;
DELETE FROM zulip.otp_static_statictoken WHERE device_id IN (
    SELECT id FROM zulip.otp_static_staticdevice WHERE user_id=:who
);
DELETE FROM zulip.otp_static_staticdevice WHERE user_id=:who;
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
        if [ "$expected" != "$status" ]; then
            printf 'Expected HTTP %s for %s, received %s\n' "$expected" "$path" "$status" >&2
            return 1
        fi
    }
    csrf() {
        sed -n 's/.*name="csrfmiddlewaretoken" value="\([a-zA-Z0-9]*\)".*/\1/p' "$fixture/body"
    }
    login() {
        local expected=$1 jar=$2
        shift 2
        request 200 /login/ "$jar"
        request "$expected" /accounts/login/ "$jar" --header "Origin: $ZULIP_NATIVE_BROWSER_ORIGIN" \
            --data-urlencode "csrfmiddlewaretoken=$(csrf)" --data-urlencode "username=$owner" \
            --data-urlencode "password@$fixture/password" "$@"
    }
    login 302 "$fixture/confirmed" --data-urlencode "otp_token@$fixture/old-1"
    request 200 "$backup" "$fixture/confirmed"
    request 200 "$backup" "$fixture/confirmed" --header "Origin: $ZULIP_NATIVE_BROWSER_ORIGIN" \
        --data-urlencode "csrfmiddlewaretoken=$(csrf)" --data-urlencode "otp_token@$fixture/old-2"
    sed -n 's/.*<li><code>\([a-f0-9]\{16\}\)<\/code><\/li>.*/\1/p' "$fixture/body" | tr -d '\n' >"$fixture/new"
    test "$(stat -c%s "$fixture/new")" = 16
    test "$(query --set=who="$who" <<'SQL'
SELECT count(*) FROM zulip.otp_static_statictoken token
JOIN zulip.otp_static_staticdevice device ON device.id=token.device_id
WHERE device.user_id=:who AND device.confirmed;
SQL
)" = 10

    login 401 "$fixture/invalidated" --data-urlencode "otp_token@$fixture/old-3"
    ! grep -qi '^set-cookie: __Host-zulip-session=' "$fixture/headers"
    request 200 "$disable" "$fixture/confirmed"
    token=$(csrf)
    sleep 1.1
    request 302 "$disable" "$fixture/confirmed" --header "Origin: $ZULIP_NATIVE_BROWSER_ORIGIN" \
        --data-urlencode "csrfmiddlewaretoken=$token" --data-urlencode "otp_token@$fixture/new"
    test "$(query --set=who="$who" <<'SQL'
SELECT count(*) FROM zulip.otp_static_staticdevice WHERE user_id=:who;
SQL
)" = 0
    login 302 "$fixture/password-only"
    printf 'Native browser replaced recovery codes, rejected an obsolete code, and disabled two-factor authentication with a current code.\n'
)
