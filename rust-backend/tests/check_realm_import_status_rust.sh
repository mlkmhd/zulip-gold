# Source with the Rust realm import status pilot and a disposable native realm.
(
    set -Eeuo pipefail
    trap 'printf "Realm import status failed at line %s\n" "$LINENO" >&2' ERR

    fixture=$(mktemp -d "$scratch/import-status.XXXXXXXX")
    query <<'SQL'
WITH registrations AS (
    INSERT INTO zulip.zerver_preregistrationrealm
        (name, org_type, default_language, string_id, email, status, created_realm_id, data_import_metadata)
    SELECT 'Import fixture', 0, 'en', entry.slug, 'owner@example.test', entry.status,
        CASE WHEN entry.completed THEN realm.id END,
        entry.metadata::jsonb || jsonb_build_object('fixture_label', entry.label)
    FROM zulip.zerver_realm AS realm CROSS JOIN (VALUES
        (1, 'not-created', 0, false, '{"is_import_work_queued":true}'),
        (2, '', 0, false, '{"is_import_work_queued":true}'),
        (3, 'already-registered', 1, true, '{}'),
        (4, '', 1, false, '{"subdomain_unavailable":true}'),
        (5, 'release-slug', 1, false, '{"subdomain_unavailable":true,"invalid_file_error_message":"Invalid test file"}'),
        (6, '', 1, false, '{"subdomain_unavailable":false}'),
        (7, '', 0, false, '{}'),
        (8, '', 2, false, '{}'),
        (9, '', 1, true, '{"need_select_realm_owner":true}'),
        (10, '', 0, false, '{}'),
        (12, '', 1, false, '{"invalid_user_emails":["test-invalid"]}')
    ) AS entry(label, slug, status, completed, metadata)
    WHERE realm.string_id=''
    RETURNING id, data_import_metadata->>'fixture_label' AS label
)
INSERT INTO zulip.confirmation_confirmation
    (object_id, date_sent, confirmation_key, content_type_id, type, realm_id, expiry_date)
SELECT registration.id, statement_timestamp(), repeat('a', 23) || substr('abcdefghijklmnopqrstuvwxyz', registration.label::integer, 1), kind.id,
    CASE WHEN registration.label='10' THEN 1 ELSE 7 END, NULL,
    statement_timestamp() + CASE WHEN registration.label='7' THEN interval '-1 hour' ELSE interval '1 hour' END
FROM registrations AS registration CROSS JOIN zulip.django_content_type AS kind
WHERE kind.app_label='zerver' AND kind.model='preregistrationrealm';
SQL

    key() {
        local alphabet=abcdefghijklmnopqrstuvwxyz
        printf 'aaaaaaaaaaaaaaaaaaaaaaa%s' "${alphabet:$1-1:1}"
    }
    get_status() {
        local label=$1 expected=$2 status
        shift 2
        status=$(native_test_request "$fixture/headers" "$fixture/body" \
            --silent --show-error --noproxy '*' --max-time 35 --cacert "$certificate" \
            --resolve "$ZULIP_NATIVE_HOST:$ZULIP_NATIVE_HTTPS_PORT:127.0.0.1" \
            "$@" "$ZULIP_NATIVE_BROWSER_ORIGIN/json/realm/import/status/$(key "$label")")
        if [ "$status" != "$expected" ]; then
            printf 'Expected HTTP %s for realm import case %s, received %s\n' "$expected" "$label" "$status" >&2
            return 1
        fi
    }
    expect_json() {
        jq -e "$@" "$fixture/body" >/dev/null
    }

    get_status 1 200
    expect_json '.result=="success" and (.status|startswith("Converting Slack data"))'
    get_status 2 200
    expect_json '.status=="Finalizing import…"'
    get_status 3 200
    expect_json --arg location "$ZULIP_NATIVE_BROWSER_ORIGIN/login/" '.status=="Done!" and .redirect==$location'
    query -c "UPDATE zulip.zerver_userprofile SET password='!initial-password-fixture'
        WHERE delivery_email='owner@example.test'"
    get_status 3 200
    if [ -n "${ZULIP_TEST_IMPORT_PASSWORD_RESET_SECRET:-}" ]; then
        expect_json --arg prefix "$ZULIP_NATIVE_BROWSER_ORIGIN/accounts/password/reset/" \
            '.status=="Done!" and (.redirect|startswith($prefix))'
        query <<'SQL' >"$fixture/account.json"
SELECT json_build_object('id', id, 'password', password, 'last_login', last_login, 'email', email)
FROM zulip.zerver_userprofile WHERE delivery_email='owner@example.test';
SQL
        TZ=UTC "${ZULIP_TEST_IMPORT_PASSWORD_REFERENCE_PYTHON:-python3}" \
            "$(dirname -- "${BASH_SOURCE[0]}")/fixtures/check_import_password_link.py" \
            "$ZULIP_TEST_IMPORT_PASSWORD_RESET_SECRET" "$fixture/account.json" "$fixture/body"
    else
        grep -Fxq 'Legacy realm import status handler' "$fixture/body"
    fi
    query <<'SQL'
INSERT INTO zulip.zerver_realmauditlog
    (event_time, backfilled, extra_data, event_type, modified_user_id, realm_id)
SELECT statement_timestamp(), false, '{}', 122, id, realm_id
FROM zulip.zerver_userprofile WHERE delivery_email='owner@example.test';
SQL
    get_status 3 200
    expect_json --arg location "$ZULIP_NATIVE_BROWSER_ORIGIN/login/" '.status=="Done!" and .redirect==$location'
    get_status 4 200
    expect_json --arg key "$(key 4)" '.redirect==("/accounts/do_confirm/"+$key) and (.status|contains("no longer available"))'
    get_status 5 200
    expect_json --arg key "$(key 5)" '.redirect==("/accounts/do_confirm/"+$key) and .status=="Invalid test file"'
    get_status 6 200
    expect_json '.status=="unexpected_import_failure" and (has("redirect")|not)'
    for label in 7 8 10 11; do
        get_status "$label" 400
        expect_json '.result=="error" and .msg=="Unauthenticated" and .code=="BAD_REQUEST"'
    done
    get_status 9 200
    expect_json --arg key "$(key 9)" '.redirect==("/realm/import/post_process/"+$key) and .status=="No users matching provided email."'

    query <<'SQL' | diff -u <(printf '%s\n' t t t) -
SELECT count(*)=1 AND bool_and(NOT (data_import_metadata ? 'subdomain_unavailable'))
FROM zulip.zerver_preregistrationrealm WHERE data_import_metadata->>'fixture_label'='5';
SELECT count(*)=1 AND bool_and(data_import_metadata->>'unexpected_import_failure'='true'
    AND data_import_metadata->>'subdomain_unavailable'='false')
FROM zulip.zerver_preregistrationrealm WHERE data_import_metadata->>'fixture_label'='6';
SELECT count(*)=3 AND bool_and(NOT (data_import_metadata ? 'unexpected_import_failure'))
FROM zulip.zerver_preregistrationrealm WHERE data_import_metadata->>'fixture_label' IN ('7','8','10');
SQL
    get_status 12 200
    if [ -n "${ZULIP_TEST_REALM_IMPORT_SUPPORT_EMAIL:-}" ]; then
        expect_json --arg key "$(key 12)" --arg support "$ZULIP_TEST_REALM_IMPORT_SUPPORT_EMAIL" \
            '.redirect==("/accounts/do_confirm/"+$key) and .status==(
                "1 Slack user has an invalid email address. Correct it in Slack, then start the import again. If you can\u0027t correct it, contact "+$support+" for help. Invalid address: test-invalid"
            )'
        if [ "${ZULIP_TEST_REALM_IMPORT_PERSIAN:-0}" = 1 ]; then
            get_status 12 200 --header 'Accept-Language: fa'
            expect_json --arg support "$ZULIP_TEST_REALM_IMPORT_SUPPORT_EMAIL" \
                '.status==("نشانی ایمیل 1 کاربر اسلک نامعتبر است. آن را در اسلک اصلاح کنید و دوباره وارد کردن را آغاز کنید. اگر نتوانستید نشانی را اصلاح کنید، برای راهنمایی با "+$support+" تماس بگیرید. نشانی نامعتبر: test-invalid")'
        fi
        query <<'SQL'
UPDATE zulip.zerver_preregistrationrealm SET string_id='released-slug',
    data_import_metadata=data_import_metadata || '{"invalid_user_emails":["first-invalid","second-invalid"],"subdomain_unavailable":true}'::jsonb
WHERE data_import_metadata ->> 'fixture_label'='12';
SQL
        get_status 12 200
        expect_json --arg key "$(key 12)" --arg support "$ZULIP_TEST_REALM_IMPORT_SUPPORT_EMAIL" \
            '.redirect==("/accounts/do_confirm/"+$key) and .status==(
                "2 Slack users have invalid email addresses. Correct them in Slack, then start the import again. If you can\u0027t correct them, contact "+$support+" for help. Invalid addresses: first-invalid, second-invalid"
            )'
        if [ "${ZULIP_TEST_REALM_IMPORT_PERSIAN:-0}" = 1 ]; then
            get_status 12 200 --header 'Accept-Language: fa'
            expect_json --arg support "$ZULIP_TEST_REALM_IMPORT_SUPPORT_EMAIL" \
                '.status==("نشانی ایمیل 2 کاربر اسلک نامعتبر است. آن‌ها را در اسلک اصلاح کنید و دوباره وارد کردن را آغاز کنید. اگر نتوانستید نشانی‌ها را اصلاح کنید، برای راهنمایی با "+$support+" تماس بگیرید. نشانی‌های نامعتبر: first-invalid, second-invalid")'
        fi
        test "$(query -c "SELECT NOT (data_import_metadata ? 'subdomain_unavailable')
            FROM zulip.zerver_preregistrationrealm WHERE data_import_metadata ->> 'fixture_label'='12'")" = t
    else
        grep -Fxq 'Legacy realm import status handler' "$fixture/body"
    fi

    root=$(query -c "SELECT id FROM zulip.zerver_realm WHERE string_id=''")
    query -c "UPDATE zulip.zerver_realm SET deactivated=true WHERE string_id=''"
    get_status 2 200
    expect_json '.status=="Importing converted Slack data…"'
    mkdir -p "$scratch/uploads/files/$root/fixture"
    printf '%s\n' 'Synthetic attachment' >"$scratch/uploads/files/$root/fixture/data.txt"
    get_status 2 200
    expect_json '.status=="Importing attachment data…"'
    query <<'SQL'
SET search_path = zulip, public;
INSERT INTO zulip.zerver_client (name) VALUES ('Realm import fixture') ON CONFLICT (name) DO NOTHING;
INSERT INTO zulip.zerver_message (subject, content, date_sent, has_attachment, has_image, has_link,
    sender_id, sending_client_id, realm_id, recipient_id, is_channel_message)
SELECT 'Imported topic', 'Synthetic imported message', statement_timestamp(), false, false, false,
    account.id, client.id, realm.id, channel.recipient_id, true
FROM zulip.zerver_realm AS realm JOIN zulip.zerver_userprofile AS account ON account.realm_id=realm.id
JOIN zulip.zerver_stream AS channel ON channel.realm_id=realm.id AND channel.name='general'
CROSS JOIN zulip.zerver_client AS client
WHERE realm.string_id='' AND account.delivery_email='owner@example.test' AND client.name='Realm import fixture';
SQL
    get_status 2 200
    expect_json '.status=="Importing messages…"'
    printf 'Rust realm import status authenticated confirmation links and preserved outcomes, redirects, and metadata updates.\n'
)
