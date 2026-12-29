# Sourced after the browser listener and disposable LDAP server have started.
(
    set -Eeuo pipefail
    trap 'printf "Native LDAP sign-in fixture failed at line %s\n" "$LINENO" >&2' ERR
    directory_password=${1:?Pass the LDAP fixture password file}
    wrong_password=${2:?Pass the incorrect fixture password file}
    account=ldap-fixture@example.test
    query --set=owner="$owner" --set=email="$account" <<'SQL'
WITH template AS (
    SELECT account.* FROM zulip.zerver_userprofile account
    JOIN zulip.zerver_realm realm ON realm.id=account.realm_id
    WHERE account.delivery_email=:'owner' AND realm.string_id=''
)
INSERT INTO zulip.zerver_userprofile
SELECT account.* FROM template CROSS JOIN LATERAL
    jsonb_populate_record(NULL::zulip.zerver_userprofile, to_jsonb(template) || jsonb_build_object(
        'id', nextval('zulip.zerver_userprofile_id_seq'), 'uuid', gen_random_uuid(),
        'email', :'email', 'delivery_email', :'email', 'full_name', 'LDAP Fixture',
        'role', 400, 'is_superuser', false, 'password', '!', 'last_login', NULL, 'recipient_id', NULL,
        'api_key', replace(gen_random_uuid()::text, '-', '')
    )) account;
SQL

    request() {
        local expected=$1 path=$2 status
        shift 2
        status=$(native_test_request "$scratch/ldap-headers" "$scratch/ldap-body"             --silent --show-error --max-time 35 --noproxy '*' --cacert "$certificate"             --resolve "$ZULIP_NATIVE_HOST:$ZULIP_NATIVE_HTTPS_PORT:127.0.0.1"             --cookie "$scratch/ldap-cookies" --cookie-jar "$scratch/ldap-cookies"             "$@" "$ZULIP_NATIVE_BROWSER_ORIGIN$path")
        if [ "$expected" != "$status" ]; then
            printf 'LDAP sign-in expected HTTP %s, received %s for %s\n' "$expected" "$status" "$path" >&2
            return 1
        fi
    }

    sign_in() {
        local expected=$1 email=$2 secret=$3 token
        : >"$scratch/ldap-cookies"
        request 200 /accounts/login/
        token=$(sed -n 's/.*name="csrfmiddlewaretoken" value="\([A-Za-z0-9]*\)".*/\1/p' "$scratch/ldap-body")
        test "${#token}" = 64
        printf '%s' "$(cat "$secret")" | request "$expected" /accounts/login/             --header "Origin: $ZULIP_NATIVE_BROWSER_ORIGIN" --data-urlencode "username=$email"             --data-urlencode "csrfmiddlewaretoken=$token" --data-urlencode 'password@-'
        if [ "$expected" = 302 ]; then
            grep -qi '^set-cookie: __Host-zulip-session=.*httponly.*path=/.*samesite=lax.*secure' "$scratch/ldap-headers"
            request 302 /accounts/login/
        else
            grep -Fq 'Your email or password is incorrect.' "$scratch/ldap-body"
            if grep -qi '^set-cookie: __Host-zulip-session=' "$scratch/ldap-headers"; then exit 1; fi
        fi
    }

    method_was_enabled=$(query -c "SELECT count(*) FROM zulip.zerver_realmauthenticationmethod method
        JOIN zulip.zerver_realm realm ON realm.id=method.realm_id
        WHERE realm.string_id='' AND method.name='LDAP'")
    query <<'SQL'
DELETE FROM zulip.zerver_realmauthenticationmethod method USING zulip.zerver_realm realm
WHERE method.realm_id=realm.id AND realm.string_id='' AND method.name='LDAP';
SQL
    sign_in 401 "$account" "$directory_password"
    query --set=email="$account" <<'SQL'
INSERT INTO zulip.zerver_realmauthenticationmethod (name,realm_id)
SELECT 'LDAP',id FROM zulip.zerver_realm WHERE string_id='';
INSERT INTO zulip.zerver_externalauthid (date_created,external_auth_method_name,external_auth_id,realm_id,user_id)
SELECT clock_timestamp(),'ldap','different-directory-id',realm_id,id
FROM zulip.zerver_userprofile WHERE delivery_email=:'email';
SQL
    sign_in 401 "$account" "$directory_password"
    query --set=email="$account" <<'SQL'
UPDATE zulip.zerver_externalauthid external SET external_auth_id='fixture-id'
FROM zulip.zerver_userprofile account
WHERE account.delivery_email=:'email' AND external.user_id=account.id AND external.external_auth_method_name='ldap';
SQL
    sign_in 401 "$account" "$wrong_password"
    sign_in 302 "$account" "$directory_password"
    test "$(query --set=email="$account" <<'SQL'
SELECT last_login IS NOT NULL AND password='!'
FROM zulip.zerver_userprofile WHERE delivery_email=:'email';
SQL
)" = t
    sign_in 302 "$owner" "$password"
    : >"$scratch/ldap-cookies"
    request 200 /api/v1/server_settings
    jq -e '.authentication_methods.ldap and .authentication_methods.password' "$scratch/ldap-body" >/dev/null
    printf '%s' "$(cat "$wrong_password")" | request 401 /api/v1/fetch_api_key \
        --data-urlencode "username=$account" --data-urlencode 'password@-'
    jq -e '.code == "AUTHENTICATION_FAILED" and (has("api_key") | not)' "$scratch/ldap-body" >/dev/null
    printf '%s' "$(cat "$directory_password")" | request 200 /api/v1/fetch_api_key \
        --data-urlencode "username=$account" --data-urlencode 'password@-'
    jq -e --arg email "$account" '.result == "success" and .email == $email
        and (.user_id | numbers) and (.api_key | test("^[A-Za-z0-9]{32}$"))' "$scratch/ldap-body" >/dev/null
    if [ "$method_was_enabled" = 0 ]; then
        query <<'SQL'
DELETE FROM zulip.zerver_realmauthenticationmethod method USING zulip.zerver_realm realm
WHERE method.realm_id=realm.id AND realm.string_id='' AND method.name='LDAP';
SQL
    fi
    printf 'Native LDAP created a browser session and returned an API key for the linked account under the organization policy.\n'
)
