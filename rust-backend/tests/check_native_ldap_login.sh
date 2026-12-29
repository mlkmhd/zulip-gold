# Sourced after the browser listener and disposable LDAP server have started.
(
    set -Eeuo pipefail
    trap 'printf "Native LDAP sign-in fixture failed at line %s\n" "$LINENO" >&2' ERR
    directory_password="$scratch/ldap-person-password"
    wrong_password="$scratch/ldap-incorrect-password"
    printf '%s' "$(cat "${1:?Pass the LDAP fixture password file}")" >"$directory_password"
    printf '%s' "$(cat "${2:?Pass the incorrect fixture password file}")" >"$wrong_password"
    account=ldap-fixture@example.test
    query --set=owner="$owner" --set=email="$account" <<'SQL'
WITH template AS (
    SELECT account.* FROM zulip.zerver_userprofile account
    JOIN zulip.zerver_realm realm ON realm.id=account.realm_id
    WHERE account.delivery_email=:'owner' AND realm.string_id=''
)
INSERT INTO zulip.zerver_userprofile
SELECT account.* FROM template
CROSS JOIN (VALUES (:'email', 'LDAP Fixture'), ('status-disabled@example.test', 'Stored Disabled Fixture Name'))
    AS fixture(email, full_name)
CROSS JOIN LATERAL
    jsonb_populate_record(NULL::zulip.zerver_userprofile, to_jsonb(template) || jsonb_build_object(
        'id', nextval('zulip.zerver_userprofile_id_seq'), 'uuid', gen_random_uuid(),
        'email', fixture.email, 'delivery_email', fixture.email, 'full_name', fixture.full_name,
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
            grep -Fq 'Your email, username, or password is incorrect.' "$scratch/ldap-body"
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
INSERT INTO zulip.zerver_externalauthid (date_created,external_auth_method_name,external_auth_id,realm_id,user_id)
SELECT clock_timestamp(),'ldap','status-disabled-id',realm_id,id
FROM zulip.zerver_userprofile WHERE delivery_email='status-disabled@example.test';
SQL
    sign_in 401 "$account" "$directory_password"
    sign_in 401 status-disabled@example.test "$directory_password"
    printf '%s' "$(cat "$directory_password")" | request 401 /api/v1/fetch_api_key \
        --data-urlencode 'username=status-disabled' --data-urlencode 'password@-'
    jq -e '.code == "AUTHENTICATION_FAILED" and (has("api_key") | not)' "$scratch/ldap-body" >/dev/null
    query --set=email="$account" <<'SQL'
UPDATE zulip.zerver_externalauthid external SET external_auth_id='fixture-id'
FROM zulip.zerver_userprofile account
WHERE account.delivery_email=:'email' AND external.user_id=account.id AND external.external_auth_method_name='ldap';
SQL
    sign_in 401 "$account" "$wrong_password"
    sign_in 302 "$account" "$directory_password"
    sign_in 401 fixture "$wrong_password"
    sign_in 302 fixture "$directory_password"
    test "$(query --set=email="$account" <<'SQL'
SELECT last_login IS NOT NULL AND password='!'
FROM zulip.zerver_userprofile WHERE delivery_email=:'email';
SQL
)" = t
    session_csrf=$(awk '$6 == "__Host-zulip-csrf" { print $7 }' "$scratch/ldap-cookies")
    test -n "$session_csrf"
    request 403 /json/fetch_api_key --header "Origin: $ZULIP_NATIVE_BROWSER_ORIGIN" \
        --data-urlencode "password@$directory_password"
    request 400 /json/fetch_api_key --header "Origin: $ZULIP_NATIVE_BROWSER_ORIGIN" \
        --header "X-CSRFToken: $session_csrf" --data-urlencode "password@$wrong_password"
    jq -e '.msg == "Password is incorrect." and (has("api_key") | not)' "$scratch/ldap-body" >/dev/null
    query <<'SQL'
DELETE FROM zulip.zerver_realmauthenticationmethod method USING zulip.zerver_realm realm
WHERE method.realm_id=realm.id AND realm.string_id='' AND method.name='Email';
SQL
    request 200 /json/fetch_api_key --header "Origin: $ZULIP_NATIVE_BROWSER_ORIGIN" \
        --header "X-CSRFToken: $session_csrf" --data-urlencode "password@$directory_password"
    jq -e --arg email "$account" '.result == "success" and .email == $email
        and (.api_key | test("^[A-Za-z0-9]{32}$"))' "$scratch/ldap-body" >/dev/null
    query <<'SQL'
INSERT INTO zulip.zerver_realmauthenticationmethod (name,realm_id)
SELECT 'Email',id FROM zulip.zerver_realm WHERE string_id='';
SQL
    sign_in 302 "$owner" "$password"
    : >"$scratch/ldap-cookies"
    request 200 /api/v1/server_settings
    jq -e '.authentication_methods.ldap and .authentication_methods.password
        and (.require_email_format_usernames | not)' "$scratch/ldap-body" >/dev/null
    printf '%s' "$(cat "$wrong_password")" | request 401 /api/v1/fetch_api_key \
        --data-urlencode "username=$account" --data-urlencode 'password@-'
    jq -e '.code == "AUTHENTICATION_FAILED" and (has("api_key") | not)' "$scratch/ldap-body" >/dev/null
    printf '%s' "$(cat "$directory_password")" | request 200 /api/v1/fetch_api_key \
        --data-urlencode 'username=fixture' --data-urlencode 'password@-'
    jq -e --arg email "$account" '.result == "success" and .email == $email
        and (.user_id | numbers) and (.api_key | test("^[A-Za-z0-9]{32}$"))' "$scratch/ldap-body" >/dev/null
    jq -er '"user = " + ((.email + ":" + .api_key) | @json)' "$scratch/ldap-body" >"$scratch/ldap-auth"
    query --set=owner="$owner" --set=email="$account" <<'SQL'
UPDATE zulip.zerver_userprofile account SET password=owner.password
FROM zulip.zerver_userprofile owner
WHERE account.delivery_email=:'email' AND owner.delivery_email=:'owner'
  AND owner.realm_id=account.realm_id;
SQL
    printf '%s' "$(openssl rand -hex 24)" >"$scratch/ldap-new-password"
    request 400 /api/v1/settings --config "$scratch/ldap-auth" --request PATCH \
        --data-urlencode "old_password@$password" --data-urlencode "new_password@$scratch/ldap-new-password"
    jq -e '.msg == "Your Zulip password is managed in LDAP"' "$scratch/ldap-body" >/dev/null

    if declare -F ldap_fixture_mail >/dev/null; then
        reset() {
            local email=$1 token
            request 200 /accounts/password/reset/
            token=$(sed -n 's/.*name="csrfmiddlewaretoken" value="\([A-Za-z0-9]*\)".*/\1/p' "$scratch/ldap-body")
            test "${#token}" = 64
            request 302 /accounts/password/reset/ --header "Origin: $ZULIP_NATIVE_BROWSER_ORIGIN" \
                --data-urlencode "csrfmiddlewaretoken=$token" --data-urlencode "email=$email"
            grep -qi '^location: /accounts/password/reset/done/' "$scratch/ldap-headers"
        }
        reset_link() {
            local email=$1
            for _ in {1..25}; do
                ldap_fixture_mail >"$scratch/ldap-mail"
                if "$mail_checks" link "$scratch/ldap-mail" "$ZULIP_NATIVE_BROWSER_ORIGIN" \
                    "$email" 'Reset your Zulip password' /accounts/password/reset/ >"$scratch/ldap-reset"; then
                    return 0
                fi
                sleep 1
            done
            printf 'LDAP fixture did not receive the expected local reset email.\n' >&2
            return 1
        }
        query <<'SQL'
DELETE FROM zulip.zerver_realmauthenticationmethod method USING zulip.zerver_realm realm
WHERE method.realm_id=realm.id AND realm.string_id='' AND method.name='LDAP';
SQL
        reset "$account"
        reset_link "$account"
        previous_link=$(sed -n 's|^url = "https://[^/]*\(/accounts/password/reset/[^"]*\)"$|\1|p' "$scratch/ldap-reset")
        test -n "$previous_link"
        request 302 "$previous_link"
        query <<'SQL'
INSERT INTO zulip.zerver_realmauthenticationmethod (name,realm_id)
SELECT 'LDAP',id FROM zulip.zerver_realm WHERE string_id='';
SQL
        request 400 "$previous_link"
        request 400 /accounts/password/reset/confirm/
        reset "$account"
        reset "$owner"
        reset_link "$owner"
        test "$(grep -Fic "To: <$account>" "$scratch/ldap-mail")" = 1
        printf 'Native LDAP kept the uniform recovery response and rejected a previously issued reset link.\n'
    fi
    test "$(query --set=owner="$owner" --set=email="$account" <<'SQL'
SELECT account.password=owner.password
FROM zulip.zerver_userprofile account JOIN zulip.zerver_userprofile owner ON account.realm_id=owner.realm_id
WHERE account.delivery_email=:'email' AND owner.delivery_email=:'owner';
SQL
)" = t
    query --set=email="$account" <<'SQL'
UPDATE zulip.zerver_userprofile SET password='!' WHERE delivery_email=:'email';
SQL

    if [ "${ZULIP_NATIVE_ENABLE_SIGNUP:-0}" = 1 ] && declare -F ldap_fixture_mail >/dev/null; then
        new_account=new-ldap-fixture@example.test
        query <<'SQL'
DELETE FROM zulip.zerver_realmauthenticationmethod method USING zulip.zerver_realm realm
WHERE method.realm_id=realm.id AND realm.string_id='' AND method.name='Email';
SQL
        open_signup() {
            local address=$1
            : >"$scratch/ldap-cookies"
            request 200 /register/
            signup_token=$(sed -n 's/.*name="csrfmiddlewaretoken" value="\([A-Za-z0-9]*\)".*/\1/p' "$scratch/ldap-body")
            test "${#signup_token}" = 64
            request 302 /accounts/home/ --header "Origin: $ZULIP_NATIVE_BROWSER_ORIGIN" \
                --data-urlencode "csrfmiddlewaretoken=$signup_token" --data-urlencode "email=$address"
            grep -qi '^location: /accounts/send_confirm/' "$scratch/ldap-headers"
            for _ in {1..25}; do
                ldap_fixture_mail >"$scratch/ldap-mail"
                if "$mail_checks" link "$scratch/ldap-mail" "$ZULIP_NATIVE_BROWSER_ORIGIN" \
                    "$address" 'Confirm your Zulip email address' /accounts/do_confirm/ >"$scratch/ldap-signup"; then
                    break
                fi
                sleep 1
            done
            signup_link=$(sed -n 's|^url = "https://[^/]*\(/accounts/do_confirm/[^"]*\)"$|\1|p' "$scratch/ldap-signup")
            test -n "$signup_link"
            request 302 "$signup_link"
            request 200 /accounts/finish-registration/
            signup_token=$(sed -n 's/.*name="csrfmiddlewaretoken" value="\([A-Za-z0-9]*\)".*/\1/p' "$scratch/ldap-body")
            test "${#signup_token}" = 64
        }
        open_signup "$new_account"
        if grep -Fq 'name="full_name"' "$scratch/ldap-body"; then
            printf 'LDAP signup with a configured name requested a local name.\n' >&2
            exit 1
        fi
        request 400 /accounts/finish-registration/ --header "Origin: $ZULIP_NATIVE_BROWSER_ORIGIN" \
            --data-urlencode "csrfmiddlewaretoken=$signup_token" --data-urlencode 'full_name=New LDAP Fixture' \
            --data-urlencode "password@$wrong_password"
        test "$(query --set=email="$new_account" <<'SQL'
SELECT count(*) FROM zulip.zerver_userprofile WHERE delivery_email=:'email';
SQL
)" = 0
        request 302 /accounts/finish-registration/ --header "Origin: $ZULIP_NATIVE_BROWSER_ORIGIN" \
            --data-urlencode "csrfmiddlewaretoken=$signup_token" --data-urlencode 'full_name=Name entered by the browser' \
            --data-urlencode "password@$directory_password"
        grep -qi '^set-cookie: __Host-zulip-session=' "$scratch/ldap-headers"
        test "$(query --set=email="$new_account" <<'SQL'
SELECT EXISTS (
    SELECT FROM zulip.zerver_userprofile account
    JOIN zulip.zerver_externalauthid external ON account.id=external.user_id AND account.realm_id=external.realm_id
    WHERE account.delivery_email=:'email' AND account.password LIKE '!%'
      AND account.full_name='New LDAP Fixture'
      AND external.external_auth_method_name='ldap' AND external.external_auth_id='new-fixture-id'
);
SQL
)" = t
        sign_in 302 new-fixture "$directory_password"
        open_signup outside-directory@example.test
        grep -Fq 'name="full_name"' "$scratch/ldap-body"
        printf '%s' "$(openssl rand -hex 24)" >"$scratch/outside-directory-password"
        request 400 /accounts/finish-registration/ --header "Origin: $ZULIP_NATIVE_BROWSER_ORIGIN" \
            --data-urlencode "csrfmiddlewaretoken=$signup_token" --data-urlencode 'full_name=Outside Directory' \
            --data-urlencode "password@$scratch/outside-directory-password"
        test "$(query -c "SELECT count(*) FROM zulip.zerver_userprofile
                         WHERE delivery_email='outside-directory@example.test'")" = 0
        query <<'SQL'
INSERT INTO zulip.zerver_realmauthenticationmethod (name,realm_id)
SELECT 'Email',id FROM zulip.zerver_realm WHERE string_id='';
SQL
        printf 'Native LDAP-only signup linked a directory account and declined a local password for an unmanaged address.\n'
    fi
    linked_user=$(query --set=email="$account" <<'SQL'
SELECT id FROM zulip.zerver_userprofile WHERE delivery_email=:'email' AND is_active;
SQL
)
    original_visibility=$(query --set=user_id="$linked_user" <<'SQL'
SELECT email_address_visibility FROM zulip.zerver_userprofile WHERE id=:user_id;
SQL
)
    previous_address=previous-ldap-address@example.test
    private_alias=private-ldap-profile@example.test
    query --set=user_id="$linked_user" --set=previous="$previous_address" --set=alias="$private_alias" <<'SQL'
UPDATE zulip.zerver_userprofile
SET delivery_email=:'previous', email=:'alias', email_address_visibility=4
WHERE id=:user_id;
SQL
    sign_in 302 fixture "$directory_password"
    request 200 /json/users/me
    jq -e --argjson user "$linked_user" '.user_id == $user' "$scratch/ldap-body" >/dev/null
    test "$(query --set=user_id="$linked_user" <<'SQL'
SELECT delivery_email || '|' || email FROM zulip.zerver_userprofile WHERE id=:user_id;
SQL
)" = "$account|$private_alias"

    query --set=user_id="$linked_user" --set=previous="$previous_address" --set=email="$account" <<'SQL'
UPDATE zulip.zerver_userprofile
SET delivery_email=:'previous', email=:'previous', email_address_visibility=1
WHERE id=:user_id;
UPDATE zulip.zerver_userprofile SET delivery_email=:'email', email=:'email'
WHERE delivery_email='status-disabled@example.test';
SQL
    : >"$scratch/ldap-cookies"
    request 200 /api/v1/fetch_api_key --data-urlencode 'username=fixture' \
        --data-urlencode "password@$directory_password"
    jq -e --arg email "$previous_address" --argjson user "$linked_user" \
        '.email == $email and .user_id == $user' "$scratch/ldap-body" >/dev/null
    query --set=user_id="$linked_user" --set=email="$account" <<'SQL'
UPDATE zulip.zerver_userprofile
SET delivery_email='status-disabled@example.test', email='status-disabled@example.test'
WHERE delivery_email=:'email' AND id<>:user_id;
SQL
    for _ in 1 2; do
        request 200 /api/v1/fetch_api_key --data-urlencode 'username=fixture' \
            --data-urlencode "password@$directory_password"
        jq -e --arg email "$account" --argjson user "$linked_user" \
            '.email == $email and .user_id == $user' "$scratch/ldap-body" >/dev/null
    done
    test "$(query --set=user_id="$linked_user" --set=email="$account" --set=previous="$previous_address" <<'SQL'
SELECT count(*) FROM zulip.zerver_realmauditlog
WHERE modified_user_id=:user_id AND acting_user_id IS NULL AND event_type=125
  AND extra_data->>'1'=:'previous' AND extra_data->>'2'=:'email';
SQL
)" = 2
    query --set=user_id="$linked_user" <<'SQL'
UPDATE zulip.zerver_externalauthid SET external_auth_id='reserved-id'
WHERE user_id=:user_id AND external_auth_method_name='ldap';
SQL
    request 200 /api/v1/fetch_api_key --data-urlencode 'username=reserved-fixture' \
        --data-urlencode "password@$directory_password"
    jq -e --arg email "$account" --argjson user "$linked_user" \
        '.email == $email and .user_id == $user' "$scratch/ldap-body" >/dev/null
    query --set=user_id="$linked_user" --set=visibility="$original_visibility" <<'SQL'
UPDATE zulip.zerver_userprofile SET email_address_visibility=:visibility WHERE id=:user_id;
UPDATE zulip.zerver_externalauthid SET external_auth_id='fixture-id'
WHERE user_id=:user_id AND external_auth_method_name='ldap';
SQL
    printf 'Native LDAP synchronized delivery email at browser and API sign-in, preserved a private alias, declined a conflict, and skipped repeat updates.\n'

    if [ "$method_was_enabled" = 0 ]; then
        query <<'SQL'
DELETE FROM zulip.zerver_realmauthenticationmethod method USING zulip.zerver_realm realm
WHERE method.realm_id=realm.id AND realm.string_id='' AND method.name='LDAP';
SQL
    fi
    printf 'Native LDAP created a browser session and returned an API key for the linked account under the organization policy.\n'
)
