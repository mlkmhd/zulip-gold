# Source with the Rust realm import status pilot, test TLS gateway, and a disposable realm.
(
    set -Eeuo pipefail
    trap 'printf "Realm import owner form failed at line %s\n" "$LINENO" >&2' ERR
    fixture=$(mktemp -d "$scratch/import-owner-form.XXXXXXXX")
    key=pppppppppppppppppppppppp
    query <<'SQL'
UPDATE zulip.zerver_userprofile SET full_name='Fixture Owner & <Product>'
WHERE delivery_email='owner@example.test';
INSERT INTO zulip.zerver_userprofile
SELECT profile.*
FROM zulip.zerver_userprofile AS owner
CROSS JOIN (VALUES
    ('ordinary', 'Alpha & Team', true, false, false),
    ('inactive', 'Inactive import account', false, false, false),
    ('bot', 'Import helper bot', true, true, false),
    ('mirror', 'Mirrored import account', true, false, true)
) AS fixture(label, full_name, active, bot, mirror)
CROSS JOIN LATERAL jsonb_populate_record(NULL::zulip.zerver_userprofile,
    to_jsonb(owner) || jsonb_build_object(
        'id', nextval('zulip.zerver_userprofile_id_seq'), 'uuid', gen_random_uuid(),
        'delivery_email', fixture.label || '@owners.example.test',
        'email', fixture.label || '@owners.example.test',
        'api_key', replace(gen_random_uuid()::text, '-', ''), 'recipient_id', NULL,
        'full_name', fixture.full_name, 'is_active', fixture.active, 'is_bot', fixture.bot,
        'bot_type', CASE WHEN fixture.bot THEN 1 END, 'bot_owner_id', CASE WHEN fixture.bot THEN owner.id END,
        'is_mirror_dummy', fixture.mirror, 'role', 400
    )) AS profile
WHERE owner.delivery_email='owner@example.test';
WITH registration AS (
    INSERT INTO zulip.zerver_preregistrationrealm
        (name, org_type, default_language, string_id, email, status, created_realm_id, data_import_metadata)
    SELECT 'Import owner fixture', 0, 'en', '', 'verified@example.test', 0, id,
        '{"need_select_realm_owner":true,"is_import_work_queued":false,"import_from":"slack"}'
    FROM zulip.zerver_realm WHERE string_id=''
    RETURNING id
)
INSERT INTO zulip.confirmation_confirmation
    (object_id, date_sent, confirmation_key, content_type_id, type, realm_id, expiry_date)
SELECT registration.id, statement_timestamp(), repeat('p', 24), kind.id, 7, NULL,
    statement_timestamp() + interval '1 hour'
FROM registration CROSS JOIN zulip.django_content_type AS kind
WHERE kind.app_label='zerver' AND kind.model='preregistrationrealm';
SQL
    request_status() {
        local expected="$1" status
        shift
        status=$(native_test_request "$fixture/headers" "$fixture/body" \
            --silent --show-error --noproxy '*' --max-time 20 --cacert "$certificate" \
            --resolve "$ZULIP_NATIVE_HOST:$ZULIP_NATIVE_HTTPS_PORT:127.0.0.1" \
            "$@" "$ZULIP_NATIVE_BROWSER_ORIGIN/realm/import/post_process/$key")
        test "$status" = "$expected"
    }
    request() {
        request_status 200 "$@"
    }
    request

    if [ "${ZULIP_TEST_REALM_IMPORT_OWNER_FORM:-0}" != 1 ]; then
        grep -Fxq 'Legacy realm import status handler' "$fixture/body"
        exit
    fi

    grep -Eiq '^cache-control: .*no-store' "$fixture/headers"
    grep -Eiq '^content-language: en[[:space:]]*$' "$fixture/headers"
    grep -Eiq '^vary: Accept-Language, Cookie[[:space:]]*$' "$fixture/headers"
    grep -Eiq '^set-cookie: __Host-csrftoken=[A-Za-z0-9]{32}; Max-Age=31449600; Path=/; Secure; HttpOnly; SameSite=Lax[[:space:]]*$' \
        "$fixture/headers"
    grep -Fq '<h1>Organization import completed!</h1>' "$fixture/body"
    grep -Fq '(<strong>verified@example.test</strong>).' "$fixture/body"
    grep -Fq "action=\"/realm/import/post_process/$key\"" "$fixture/body"
    grep -Fq "name=\"key\" value=\"$key\"" "$fixture/body"
    grep -Fq 'name="user_id"' "$fixture/body"
    grep -Fq '<option value="" selected>Create new account</option>' "$fixture/body"
    owner_id=$(query -c "SELECT id FROM zulip.zerver_userprofile WHERE delivery_email='owner@example.test'")
    grep -Fq "<option value=\"$owner_id\">Fixture Owner &amp; &lt;Product&gt; (owner@example.test)</option>" "$fixture/body"
    option_count=$(query -c "SELECT count(*) + 1
        FROM zulip.zerver_userprofile JOIN zulip.zerver_realm ON zerver_realm.id=realm_id
        WHERE string_id='' AND is_active AND NOT is_bot AND NOT is_mirror_dummy AND NOT is_deleted")
    test "$(grep -Fo '<option ' "$fixture/body" | wc -l)" = "$option_count"
    grep -Eq 'Alpha &amp; Team .*Fixture Owner &amp; &lt;Product&gt;' "$fixture/body"
    if grep -Eq '(Inactive import account|Import helper bot|Mirrored import account)' "$fixture/body"; then
        exit 1
    fi

    csrf_cookie=$(sed -nE 's/^set-cookie: __Host-csrftoken=([A-Za-z0-9]+);.*/\1/ip' "$fixture/headers")
    first_token=$(sed -nE 's/^<input type="hidden" name="csrfmiddlewaretoken" value="([A-Za-z0-9]+)">$/\1/p' "$fixture/body")
    request --cookie "__Host-csrftoken=$csrf_cookie"
    grep -Eiq '^content-language: en[[:space:]]*$' "$fixture/headers"
    if grep -iq '^set-cookie:' "$fixture/headers"; then exit 1; fi
    second_token=$(sed -nE 's/^<input type="hidden" name="csrfmiddlewaretoken" value="([A-Za-z0-9]+)">$/\1/p' "$fixture/body")
    "${ZULIP_TEST_IMPORT_PASSWORD_REFERENCE_PYTHON:-python3}" - "$csrf_cookie" "$first_token" "$second_token" <<'PY'
import sys

from django.middleware.csrf import _check_token_format, _does_token_match

secret, first_token, second_token = sys.argv[1:]
assert first_token != second_token
for token in (first_token, second_token):
    _check_token_format(token)
    assert _does_token_match(token, secret)
PY

    if [ "${ZULIP_TEST_REALM_IMPORT_PERSIAN:-0}" = 1 ]; then
        request --header 'Accept-Language: fa'
        grep -Eiq '^content-language: fa[[:space:]]*$' "$fixture/headers"
        grep -Fq '<html lang="fa" dir="rtl">' "$fixture/body"
        grep -Fq 'حساب خود را انتخاب کنید' "$fixture/body"
        grep -Fq '<strong>verified@example.test</strong>' "$fixture/body"
    fi

    request --data-urlencode "key=$key" --data-urlencode "user_id=$owner_id" \
        --data-urlencode "csrfmiddlewaretoken=$second_token" --cookie "__Host-csrftoken=$csrf_cookie"
    grep -Fxq 'Legacy realm import status handler' "$fixture/body"

    if [ "${ZULIP_TEST_REALM_IMPORT_OWNER_ACTIVATION:-0}" = 1 ]; then
        request --header "Origin: $ZULIP_NATIVE_BROWSER_ORIGIN" \
            --data-urlencode "key=$key" --data-urlencode 'user_id=' \
            --data-urlencode 'csrfmiddlewaretoken=invalid' --cookie "__Host-csrftoken=$csrf_cookie"
        grep -Fxq 'Legacy realm import status handler' "$fixture/body"
        request --header 'Origin: https://elsewhere.example.test' \
            --data-urlencode "key=$key" --data-urlencode 'user_id=' \
            --data-urlencode "csrfmiddlewaretoken=$second_token" --cookie "__Host-csrftoken=$csrf_cookie"
        grep -Fxq 'Legacy realm import status handler' "$fixture/body"
        test "$(query -c "SELECT count(*) FROM zulip.zerver_preregistrationuser WHERE email='verified@example.test'")" = 0

        submit_activation() {
            local name=$1
            native_test_request "$fixture/activation-$name-headers" "$fixture/activation-$name-body" \
                --silent --show-error --noproxy '*' --max-time 20 --cacert "$certificate" \
                --resolve "$ZULIP_NATIVE_HOST:$ZULIP_NATIVE_HTTPS_PORT:127.0.0.1" \
                --header "Origin: $ZULIP_NATIVE_BROWSER_ORIGIN" \
                --data-urlencode "key=$key" --data-urlencode 'user_id=' \
                --data-urlencode "csrfmiddlewaretoken=$second_token" --cookie "__Host-csrftoken=$csrf_cookie" \
                "$ZULIP_NATIVE_BROWSER_ORIGIN/realm/import/post_process/$key" \
                >"$fixture/activation-$name-status"
        }

        submit_activation first &
        first_activation=$!
        submit_activation second &
        second_activation=$!
        wait "$first_activation"
        wait "$second_activation"
        for name in first second; do
            test "$(cat "$fixture/activation-$name-status")" = 302
            grep -Eiq '^cache-control: .*no-store' "$fixture/activation-$name-headers"
            sed -nE 's/^location: (.+)\r$/\1/ip' "$fixture/activation-$name-headers" >"$fixture/activation-$name-url"
        done
        cmp "$fixture/activation-first-url" "$fixture/activation-second-url"
        activation_url=$(cat "$fixture/activation-first-url")
        activation_key=${activation_url#"$ZULIP_NATIVE_BROWSER_ORIGIN/accounts/do_confirm/"}
        test "$activation_url" = "$ZULIP_NATIVE_BROWSER_ORIGIN/accounts/do_confirm/$activation_key"
        [[ "$activation_key" =~ ^[a-zA-Z0-9]{24}$ ]]
        test "$(query -c "SELECT count(*) FROM zulip.zerver_preregistrationuser WHERE email='verified@example.test'")" = 1
        activation_state=$(query -v activation_key="$activation_key" -v activation_url="$activation_url" <<'SQL'
SELECT signup.invited_as, signup.is_realm_importer, signup.include_realm_default_subscriptions,
       signup.status, registration.status, registration.data_import_metadata->>'need_select_realm_owner',
       extract(epoch FROM confirmation.expiry_date-confirmation.date_sent)::integer
FROM zulip.confirmation_confirmation AS confirmation
JOIN zulip.zerver_preregistrationuser AS signup ON signup.id=confirmation.object_id
    AND signup.realm_id=confirmation.realm_id
JOIN zulip.django_content_type AS kind ON kind.id=confirmation.content_type_id
JOIN zulip.zerver_preregistrationrealm AS registration ON registration.created_realm_id=signup.realm_id
    AND registration.email=signup.email
WHERE confirmation.confirmation_key=:'activation_key' AND confirmation.type=1
    AND kind.app_label='zerver' AND kind.model='preregistrationuser'
    AND registration.data_import_metadata->>'user_activation_url'=:'activation_url';
SQL
)
        test "$activation_state" = '100|t|t|0|0|true|172800'
    fi

    query -c "UPDATE zulip.zerver_preregistrationrealm SET status=1 WHERE email='verified@example.test'"
    request
    grep -Fxq 'Legacy realm import status handler' "$fixture/body"
    query <<'SQL'
UPDATE zulip.zerver_preregistrationrealm
SET data_import_metadata=jsonb_set(data_import_metadata, '{need_select_realm_owner}', 'false')
WHERE email='verified@example.test';
SQL
    request_status 302
    grep -Fxiq "location: $ZULIP_NATIVE_BROWSER_ORIGIN/accounts/login/" <(tr -d '\r' <"$fixture/headers")
    grep -Eiq '^cache-control: .*no-store' "$fixture/headers"
    if grep -iq '^set-cookie:' "$fixture/headers"; then exit 1; fi

    query -c "UPDATE zulip.zerver_preregistrationrealm SET created_realm_id=NULL
        WHERE email='verified@example.test'"
    request
    grep -Fxq 'Legacy realm import status handler' "$fixture/body"
    query -c "UPDATE zulip.zerver_preregistrationrealm SET created_realm_id=(SELECT id
        FROM zulip.zerver_realm WHERE string_id='') WHERE email='verified@example.test'"
    query -c "UPDATE zulip.confirmation_confirmation SET expiry_date=statement_timestamp() - interval '1 minute'
        WHERE confirmation_key=repeat('p', 24)"
    request
    grep -Fxq 'Legacy realm import status handler' "$fixture/body"
    printf 'Rust realm import owner form, login redirect, and Django CSRF compatibility passed\n'
)
