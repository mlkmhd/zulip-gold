# Source with the staged import status and native password recovery routes.
(
    set -Eeuo pipefail
    fixture=$(mktemp -d "$scratch/import-password-confirm.XXXXXXXX")
    curl_args=(--silent --show-error --noproxy '*' --max-time 25 --cacert "$certificate"
        --resolve "$ZULIP_NATIVE_HOST:$ZULIP_NATIVE_HTTPS_PORT:127.0.0.1")
    origin=$ZULIP_NATIVE_BROWSER_ORIGIN
    request() {
        local expected=$1 path=$2 status
        shift 2
        status=$(native_test_request "$fixture/headers" "$fixture/body" "${curl_args[@]}" \
            --cookie "$fixture/cookies" --cookie-jar "$fixture/cookies" "$@" "$origin$path")
        if [ "$expected" != "$status" ]; then
            printf 'Expected HTTP %s, received %s while confirming the initial password\n' "$expected" "$status" >&2
            return 1
        fi
    }
    location() { grep -i '^location:' "$fixture/headers" | cut -d' ' -f2- | tr -d '\r'; }
    csrf() { sed -n 's/.*name="csrfmiddlewaretoken" value="\([A-Za-z0-9]*\)".*/\1/p' "$fixture/body"; }

    query <<'SQL'
WITH imported AS (
    INSERT INTO zulip.zerver_preregistrationrealm
        (name, org_type, default_language, string_id, email, status, created_realm_id, data_import_metadata)
    SELECT 'Imported test organization', 0, 'en', '', 'owner@example.test', 1, id, '{}'
    FROM zulip.zerver_realm WHERE string_id=''
    RETURNING id
)
INSERT INTO zulip.confirmation_confirmation
    (object_id, date_sent, confirmation_key, content_type_id, type, expiry_date)
SELECT imported.id, statement_timestamp(), repeat('v', 24), kind.id, 7, statement_timestamp() + interval '1 hour'
FROM imported CROSS JOIN zulip.django_content_type kind
WHERE kind.app_label='zerver' AND kind.model='preregistrationrealm';
UPDATE zulip.zerver_userprofile SET password='!synthetic-import-fixture'
WHERE delivery_email='owner@example.test';
SQL
    status_path="/json/realm/import/status/vvvvvvvvvvvvvvvvvvvvvvvv"
    request 200 "$status_path"
    reset_url=$(jq -er --arg prefix "$origin/accounts/password/reset/" '
        .redirect | select(startswith($prefix))' "$fixture/body")
    reset_path=${reset_url#"$origin"}
    request 302 "$reset_path"
    confirm=/accounts/password/reset/confirm/
    test "$(location)" = "$confirm"
    request 200 "$confirm"
    token=$(csrf)
    test -n "$token"
    openssl rand -hex 24 | tr -d '\n' >"$fixture/password"
    request 302 "$confirm" --header "Origin: $origin" --data-urlencode "csrfmiddlewaretoken=$token" \
        --data-urlencode "new_password1@$fixture/password" --data-urlencode "new_password2@$fixture/password"
    test "$(location)" = /accounts/password/done/
    request 400 "$reset_path"
    request 200 "$status_path"
    jq -e --arg login "$origin/login/" '.status=="Done!" and .redirect==$login' "$fixture/body" >/dev/null
    request 200 /login/
    token=$(csrf)
    request 302 /accounts/login/ --header "Origin: $origin" --data-urlencode "csrfmiddlewaretoken=$token" \
        --data-urlencode 'username=owner@example.test' --data-urlencode "password@$fixture/password"
    grep -qi '^location: /' "$fixture/headers"
    grep -qi '^set-cookie: __Host-zulip-session=.*httponly.*path=/.*samesite=lax.*secure' "$fixture/headers"
    test "$(query -c "SELECT count(*) FROM zulip.zerver_realmauditlog a
        JOIN zulip.zerver_userprofile u ON u.id=a.modified_user_id
        WHERE u.delivery_email='owner@example.test' AND a.event_type=122")" = 1
    printf 'Native browser accepted the imported owner’s initial-password link, then required the new password.\n'
)
