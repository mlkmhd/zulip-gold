# Sourced by the native installation fixture after the mail worker starts.
(
    set -Eeuo pipefail
    recipient=${digest_recipient:-signup@example.test}
    token=$(openssl rand -hex 20)
    marker=$(openssl rand -hex 12)
    unsubscribe="$ZULIP_NATIVE_BROWSER_ORIGIN/accounts/unsubscribe/digest/$token"
    previous=$(query --set=recipient="$recipient" <<'SQL'
SELECT r.digest_emails_enabled || ' ' || u.enable_digest_emails
FROM zulip.zerver_userprofile u JOIN zulip.zerver_realm r ON r.id = u.realm_id
WHERE u.delivery_email = :'recipient' AND r.string_id = '';
SQL
    )
    read -r realm_previous user_previous <<< "$previous"
    test -n "$user_previous"
    query --set=recipient="$recipient" --set=token="$token" <<'SQL'
UPDATE zulip.zerver_realm SET digest_emails_enabled = true WHERE string_id = '';
UPDATE zulip.zerver_userprofile SET enable_digest_emails = true
WHERE delivery_email = :'recipient' AND realm_id = (SELECT id FROM zulip.zerver_realm WHERE string_id = '');
INSERT INTO zulip.confirmation_confirmation (type, content_type_id, object_id, date_sent, expiry_date, confirmation_key, realm_id)
SELECT 4, model.id, u.id, now(), now() + interval '1 day', :'token', u.realm_id
FROM zulip.zerver_userprofile u JOIN zulip.zerver_realm r ON r.id = u.realm_id
JOIN zulip.django_content_type model ON (model.app_label, model.model) = ('zerver', 'userprofile')
WHERE u.delivery_email = :'recipient' AND r.string_id = '';
SQL
    enqueue() {
        query --set=recipient="$recipient" --set=unsubscribe="$unsubscribe" --set=show="$1" \
            --set=marker="$marker" --set=origin="$ZULIP_NATIVE_BROWSER_ORIGIN" <<'SQL'
WITH recipient AS MATERIALIZED (
    SELECT u.id, u.realm_id FROM zulip.zerver_userprofile u JOIN zulip.zerver_realm r ON r.id = u.realm_id
    WHERE u.delivery_email = :'recipient' AND r.string_id = ''
), job AS (
    INSERT INTO zulip.zerver_scheduledemail (realm_id, scheduled_timestamp, type, data)
    SELECT realm_id, now() - interval '1 second', 2, jsonb_build_object(
        'template_prefix', 'zerver/emails/digest', 'language', 'en',
        'context', jsonb_build_object('realm_name', 'Native digest fixture', 'realm_url', :'origin',
            'unsubscribe_link', :'unsubscribe', 'show_message_content', :'show'::boolean,
            'message_content_disabled_by_realm', false, 'message_content_disabled_by_user', true,
            'new_messages_count', 9, 'new_streams_count', 2, 'hot_conversations', :'marker'))::text
    FROM recipient RETURNING id
)
INSERT INTO zulip.zerver_scheduledemail_users (scheduledemail_id, userprofile_id)
SELECT job.id, recipient.id FROM job CROSS JOIN recipient RETURNING scheduledemail_id;
SQL
    }
    capture() {
        if [ -n "${digest_mail_log:-}" ]; then
            cat "$digest_mail_log"
        else
            docker logs "$relay"
        fi
    }
    rich=$(enqueue true)
    hidden=$(enqueue false)
    for _ in {1..30}; do
        capture | tr -d '\r' > "$scratch/native-digest-mail"
        if grep -Fq "List-Unsubscribe: <$unsubscribe>" "$scratch/native-digest-mail"; then break; fi
        sleep 1
    done
    test "$(grep -Fc "List-Unsubscribe: <$unsubscribe>" "$scratch/native-digest-mail")" = 1
    body=$(awk -v header="List-Unsubscribe: <$unsubscribe>" '
        /^From: / { selected=0; content=0 }
        $0 == header { selected=1 }
        selected && /^$/ { content=1; next }
        content { print }
    ' "$scratch/native-digest-mail" | base64 -d)
    grep -Fq 'You have 9 new messages, and there are 2 new channels in Native digest fixture.' <<< "$body"
    grep -Fq 'you have chosen to hide message content' <<< "$body"
    grep -Fq "$unsubscribe" <<< "$body"
    if grep -Fq "$marker" <<< "$body"; then exit 1; fi
    for _ in {1..10}; do
        if [ "$(query -c "SELECT id FROM zulip.zerver_scheduledemail WHERE id IN ($rich,$hidden)")" = "$rich" ]; then break; fi
        sleep 1
    done
    test "$(query -c "SELECT id FROM zulip.zerver_scheduledemail WHERE id IN ($rich,$hidden)")" = "$rich"
    status=$(native_test_request "$scratch/native-digest-headers" "$scratch/native-digest-body" \
        --silent --show-error --max-time 35 --noproxy '*' --cacert "$certificate" \
        --resolve "$ZULIP_NATIVE_HOST:$ZULIP_NATIVE_HTTPS_PORT:127.0.0.1" \
        --data 'List-Unsubscribe=One-Click' "$unsubscribe")
    test "$status" = 200
    test -z "$(query -c "SELECT id FROM zulip.zerver_scheduledemail WHERE id = $rich")"
    skipped=$(enqueue false)
    for _ in {1..25}; do
        if [ -z "$(query -c "SELECT id FROM zulip.zerver_scheduledemail WHERE id = $skipped")" ]; then break; fi
        sleep 1
    done
    test -z "$(query -c "SELECT id FROM zulip.zerver_scheduledemail WHERE id = $skipped")"
    capture | tr -d '\r' > "$scratch/native-digest-mail"
    test "$(grep -Fc "List-Unsubscribe: <$unsubscribe>" "$scratch/native-digest-mail")" = 1
    query --set=recipient="$recipient" --set=token="$token" --set=realm="$realm_previous" --set=user="$user_previous" <<'SQL'
UPDATE zulip.zerver_realm SET digest_emails_enabled = :'realm'::boolean WHERE string_id = '';
UPDATE zulip.zerver_userprofile SET enable_digest_emails = :'user'::boolean
WHERE delivery_email = :'recipient' AND realm_id = (SELECT id FROM zulip.zerver_realm WHERE string_id = '');
DELETE FROM zulip.confirmation_confirmation WHERE confirmation_key = :'token';
SQL
    printf 'Native SMTP delivered the content-hidden digest and respected one-click unsubscribe.\n'
)
