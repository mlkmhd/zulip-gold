# Sourced by the native Compose fixture with the installed owner's account.
(
    set -Eeuo pipefail
    key=abcdefghijklmnopqrstuvwx
    expired=bcdefghijklmnopqrstuvwxy
    legacy=abcdefabcdefabcdefabcdefabcdefabcdefabcd
    before=$(query --set=owner="$owner" <<'SQL'
SELECT json_build_object(
    'missed', enable_offline_email_notifications, 'digest', enable_digest_emails,
    'login', enable_login_emails, 'marketing', enable_marketing_emails
) FROM zulip.zerver_userprofile WHERE delivery_email=:'owner';
SQL
)
    query --set=key="$key" --set=expired="$expired" --set=legacy="$legacy" --set=owner="$owner" <<'SQL' >/dev/null
WITH account AS (
    UPDATE zulip.zerver_userprofile SET enable_offline_email_notifications=true,
        enable_digest_emails=true, enable_login_emails=true, enable_marketing_emails=true
    WHERE delivery_email=:'owner' RETURNING id, realm_id
)
INSERT INTO zulip.confirmation_confirmation
    (confirmation_key, object_id, realm_id, type, content_type_id, date_sent, expiry_date)
SELECT fixture.key, account.id, account.realm_id, 4, content.id, now(), fixture.expiry
FROM account JOIN zulip.django_content_type AS content ON content.app_label='zerver' AND content.model='userprofile'
CROSS JOIN (VALUES (:'key', NULL::timestamptz), (:'expired', now()-interval '1 hour'), (:'legacy', NULL)) AS fixture(key, expiry);
WITH emails AS (
    INSERT INTO zulip.zerver_scheduledemail (realm_id, type, data, scheduled_timestamp)
    SELECT realm_id, fixture.kind, '{"native_unsubscribe_fixture":true}', now()+interval '1 day'
    FROM zulip.zerver_userprofile CROSS JOIN (VALUES (1), (2)) AS fixture(kind)
    WHERE delivery_email=:'owner' RETURNING id
)
INSERT INTO zulip.zerver_scheduledemail_users (scheduledemail_id, userprofile_id)
SELECT emails.id, account.id FROM emails
CROSS JOIN zulip.zerver_userprofile AS account WHERE account.delivery_email=:'owner';
SQL
    request() {
        local expected=$1 category=$2 token=$3 status
        shift 3
        status=$(native_test_request "$scratch/email-unsubscribe-headers" "$scratch/email-unsubscribe-body" \
            --silent --show-error --max-time 30 --noproxy '*' --cacert "$certificate" \
            --resolve "$ZULIP_NATIVE_HOST:$ZULIP_NATIVE_HTTPS_PORT:127.0.0.1" \
            "$@" "$ZULIP_NATIVE_BROWSER_ORIGIN/accounts/unsubscribe/$category/$token")
        test "$status" = "$expected"
        grep -iq '^referrer-policy: no-referrer' "$scratch/email-unsubscribe-headers"
    }
    request 404 marketing "$expired"
    request 404 marketing "$key" --header 'Host: incorrect.test'
    test "$(query --set=owner="$owner" <<'SQL'
SELECT enable_marketing_emails FROM zulip.zerver_userprofile WHERE delivery_email=:'owner';
SQL
)" = t
    request 200 missed_messages "$key"
    request 200 digest "$key" --data-urlencode 'List-Unsubscribe=One-Click'
    request 200 login "$legacy"
    request 200 marketing "$key"
    grep -Fq 'You have unsubscribed from Zulip marketing emails.' "$scratch/email-unsubscribe-body"
    test "$(query --set=owner="$owner" <<'SQL'
SELECT NOT (enable_offline_email_notifications OR enable_digest_emails OR enable_login_emails OR enable_marketing_emails)
   AND ARRAY[1] = ARRAY(
       SELECT type::integer FROM zulip.zerver_scheduledemail AS email
       JOIN zulip.zerver_scheduledemail_users AS recipient ON recipient.scheduledemail_id=email.id
       WHERE recipient.userprofile_id=account.id AND email.data::jsonb->>'native_unsubscribe_fixture'='true'
       ORDER BY type
   )
FROM zulip.zerver_userprofile AS account WHERE account.delivery_email=:'owner';
SQL
)" = t
    query --set=owner="$owner" --set=previous="$before" --set=key="$key" --set=expired="$expired" --set=legacy="$legacy" <<'SQL' >/dev/null
UPDATE zulip.zerver_userprofile SET enable_offline_email_notifications=(:'previous'::jsonb->>'missed')::boolean,
    enable_digest_emails=(:'previous'::jsonb->>'digest')::boolean,
    enable_login_emails=(:'previous'::jsonb->>'login')::boolean,
    enable_marketing_emails=(:'previous'::jsonb->>'marketing')::boolean
WHERE delivery_email=:'owner';
DELETE FROM zulip.zerver_scheduledemail_users WHERE scheduledemail_id IN (
    SELECT id FROM zulip.zerver_scheduledemail WHERE data::jsonb->>'native_unsubscribe_fixture'='true'
);
DELETE FROM zulip.zerver_scheduledemail WHERE data::jsonb->>'native_unsubscribe_fixture'='true';
DELETE FROM zulip.confirmation_confirmation WHERE confirmation_key IN (:'key', :'expired', :'legacy');
SQL
    printf 'Native email unsubscribe accepted current and legacy links, rejected expired and foreign-host requests, and cleared queued digests.\n'
)
