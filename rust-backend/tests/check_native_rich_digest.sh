# Sourced after the content-hidden digest delivery checks.
(
    set -Eeuo pipefail
    recipient=${digest_recipient:-signup@example.test}
    token=$(openssl rand -hex 20)
    muted_token=$(openssl rand -hex 20)
    origin="$ZULIP_NATIVE_BROWSER_ORIGIN"
    previous=$(query --set=recipient="$recipient" <<'SQL'
SELECT jsonb_build_array(r.digest_emails_enabled, r.message_content_allowed_in_email_notifications,
    u.enable_digest_emails, u.message_content_in_email_notifications)
FROM zulip.zerver_userprofile u JOIN zulip.zerver_realm r ON r.id = u.realm_id
WHERE u.delivery_email = :'recipient' AND r.string_id = '';
SQL
    )
    query --set=recipient="$recipient" <<'SQL'
UPDATE zulip.zerver_realm SET digest_emails_enabled=true, message_content_allowed_in_email_notifications=true
WHERE string_id='';
UPDATE zulip.zerver_userprofile SET enable_digest_emails=true, message_content_in_email_notifications=true
WHERE delivery_email=:'recipient' AND realm_id=(SELECT id FROM zulip.zerver_realm WHERE string_id='');
INSERT INTO zulip.zerver_subscription (active, is_user_active, is_muted, color, pin_to_top, recipient_id, user_profile_id)
SELECT true, true, false, '#76ce90', false, channel.recipient_id, u.id
FROM zulip.zerver_realm r JOIN zulip.zerver_userprofile u ON u.realm_id=r.id AND u.delivery_email=:'recipient'
JOIN zulip.zerver_stream channel ON channel.realm_id=r.id AND channel.name='general'
WHERE r.string_id=''
ON CONFLICT (user_profile_id, recipient_id) DO UPDATE SET active=true, is_user_active=true, is_muted=false;
INSERT INTO zulip.zerver_usertopic (user_profile_id, stream_id, recipient_id, topic_name, visibility_policy, last_updated)
SELECT u.id, channel.id, channel.recipient_id, 'digest mute fixture', 1, now()
FROM zulip.zerver_realm r JOIN zulip.zerver_userprofile u ON u.realm_id=r.id AND u.delivery_email=:'recipient'
JOIN zulip.zerver_stream channel ON channel.realm_id=r.id AND channel.name='general'
WHERE r.string_id='';
SQL
    channel=$(query -c "SELECT id FROM zulip.zerver_stream WHERE name='general' AND realm_id=
        (SELECT id FROM zulip.zerver_realm WHERE string_id='')")
    enqueue() {
        query --set=recipient="$recipient" --set=token="$1" --set=topic="$2" --set=sample="$3" \
            --set=origin="$origin" --set=channel="$channel" <<'SQL'
WITH recipient AS MATERIALIZED (
    SELECT u.id, u.realm_id, :'origin'::text || '/#narrow/channel/' || :'channel'::text || '-general' AS link
    FROM zulip.zerver_userprofile u JOIN zulip.zerver_realm r ON r.id = u.realm_id
    WHERE u.delivery_email = :'recipient' AND r.string_id = ''
), job AS (
    INSERT INTO zulip.zerver_scheduledemail (realm_id, scheduled_timestamp, type, data)
    SELECT realm_id, now() - interval '1 second', 2, jsonb_build_object(
        'template_prefix', 'zerver/emails/digest', 'language', 'en',
        'context', jsonb_build_object('realm_name', 'Native digest fixture', 'realm_url', :'origin',
            'unsubscribe_link', :'origin' || '/accounts/unsubscribe/digest/' || :'token', 'show_message_content', true,
            'new_channels', jsonb_build_object('plain', jsonb_build_array('general'),
                'html', jsonb_build_array(format('<a href=%L>general</a>', link))),
            'hot_conversations', jsonb_build_array(jsonb_build_object('participants', jsonb_build_array('Alice', 'Bob'),
                'count', 3, 'first_few_messages', jsonb_build_object(
                    'header', jsonb_build_object('plain', '#general > ' || :'topic', 'html',
                        format('<a href=%L>general</a> &gt; <a href=%L>topic</a>', link, link || '/topic/' || replace(:'topic', ' ', '.20'))),
                    'senders', jsonb_build_array(jsonb_build_object('sender', 'Alice', 'content',
                        jsonb_build_array(jsonb_build_object('plain', :'sample', 'html', '<p>Sample</p>')))))))))::text
    FROM recipient RETURNING id
)
INSERT INTO zulip.zerver_scheduledemail_users (scheduledemail_id, userprofile_id)
SELECT job.id, recipient.id FROM job CROSS JOIN recipient RETURNING scheduledemail_id;
SQL
    }
    muted=$(enqueue "$muted_token" 'digest mute fixture' 'This muted digest excerpt must stay private.')
    visible=$(enqueue "$token" 'digest public fixture' 'The digest includes this public channel excerpt.')
    capture() {
        if [ -n "${digest_mail_log:-}" ]; then cat "$digest_mail_log"; else docker logs "$relay"; fi
    }
    unsubscribe="$origin/accounts/unsubscribe/digest/$token"
    for _ in {1..30}; do
        capture | tr -d '\r' > "$scratch/native-rich-digest-mail"
        if grep -Fq "List-Unsubscribe: <$unsubscribe>" "$scratch/native-rich-digest-mail"; then break; fi
        sleep 1
    done
    test "$(grep -Fc "List-Unsubscribe: <$unsubscribe>" "$scratch/native-rich-digest-mail")" = 1
    body=$(awk -v header="List-Unsubscribe: <$unsubscribe>" '
        /^From: / { selected=0; content=0 }
        $0 == header { selected=1 }
        selected && /^$/ { content=1; next }
        content { print }
    ' "$scratch/native-rich-digest-mail" | base64 -d)
    grep -Fq 'The digest includes this public channel excerpt.' <<< "$body"
    grep -Fq '+ 3 more messages by Alice and Bob.' <<< "$body"
    grep -Fq '** New channels **' <<< "$body"
    if grep -Fq "$muted_token" "$scratch/native-rich-digest-mail"; then exit 1; fi
    for _ in {1..10}; do
        if [ "$(query -c "SELECT id FROM zulip.zerver_scheduledemail WHERE id IN ($muted,$visible)")" = "$muted" ]; then break; fi
        sleep 1
    done
    test "$(query -c "SELECT id FROM zulip.zerver_scheduledemail WHERE id IN ($muted,$visible)")" = "$muted"
    query --set=recipient="$recipient" --set=previous="$previous" --set=muted="$muted" <<'SQL'
DELETE FROM zulip.zerver_scheduledemail_users WHERE scheduledemail_id=:'muted';
DELETE FROM zulip.zerver_scheduledemail WHERE id=:'muted';
DELETE FROM zulip.zerver_usertopic WHERE topic_name='digest mute fixture' AND user_profile_id IN (
    SELECT u.id FROM zulip.zerver_realm r JOIN zulip.zerver_userprofile u ON u.realm_id=r.id
    WHERE r.string_id='' AND u.delivery_email=:'recipient');
UPDATE zulip.zerver_realm SET digest_emails_enabled = (:'previous'::jsonb->>0)::boolean,
    message_content_allowed_in_email_notifications = (:'previous'::jsonb->>1)::boolean WHERE string_id='';
UPDATE zulip.zerver_userprofile SET enable_digest_emails = (:'previous'::jsonb->>2)::boolean,
    message_content_in_email_notifications = (:'previous'::jsonb->>3)::boolean
WHERE delivery_email=:'recipient' AND realm_id=(SELECT id FROM zulip.zerver_realm WHERE string_id='');
SQL
    printf 'Native SMTP delivered the rich digest and held queued content from a muted topic.\n'
)
