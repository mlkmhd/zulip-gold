# Source with the disposable channel email gateway and SMTP listener active.
(
    set -Eeuo pipefail
    trap 'printf "Native SMTP ingress failed at line %s\n" "$LINENO" >&2' ERR
    address=$(query <<'SQL'
SELECT 'general.' || a.email_token || '.show-sender@inbox.example.test'
FROM zulip.zerver_channelemailaddress a
JOIN zulip.zerver_stream s ON s.id=a.channel_id AND s.realm_id=a.realm_id
JOIN zulip.zerver_userprofile sender ON sender.id=a.sender_id
JOIN zulip.zerver_realm r ON r.id=a.realm_id
WHERE r.string_id='' AND s.name='general' AND sender.delivery_email='emailgateway@zulip.com' AND NOT a.deactivated
ORDER BY a.id LIMIT 1;
SQL
)
    [[ "$address" =~ ^general\.[a-f0-9]{32}\.show-sender@inbox\.example\.test$ ]]
    smtp_options=(
        --silent --show-error --max-time 30 --noproxy '*' --ssl-reqd
        --cacert "$scratch/smtp-listener-cert.pem"
        --resolve "$ZULIP_NATIVE_HOST:$ZULIP_NATIVE_CHANNEL_SMTP_PORT:127.0.0.1"
        --url "smtp://$ZULIP_NATIVE_HOST:$ZULIP_NATIVE_CHANNEL_SMTP_PORT"
        --mail-from sender@example.test
    )
    printf '%s\r\n' 'From: Sender <sender@example.test>' 'Subject: SMTP ingress fixture' \
        'Content-Type: text/plain; charset=utf-8' '' '. A line starting with a dot.' >"$scratch/smtp-ingress.eml"
    for attempt in {1..30}; do
        if curl "${smtp_options[@]}" --mail-rcpt "$address" --upload-file "$scratch/smtp-ingress.eml" \
            >"$scratch/smtp-response" 2>"$scratch/smtp-error"; then
            break
        fi
        if [ "$attempt" = 30 ]; then
            cat "$scratch/smtp-error" >&2
            exit 1
        fi
        sleep .2
    done
    curl "${smtp_options[@]}" --mail-rcpt "$address" --upload-file "$scratch/smtp-ingress.eml"
    if status=$(curl "${smtp_options[@]}" --mail-rcpt wrong@example.test \
        --upload-file "$scratch/smtp-ingress.eml" --write-out '%{response_code}' 2>"$scratch/smtp-error"); then
        rejected=0
    else
        rejected=$?
    fi
    test "$rejected" -ne 0 && test "$status" = 550
    test "$(query <<'SQL'
SELECT count(*) FROM zulip.zerver_message
WHERE subject='SMTP ingress fixture' AND content LIKE '%. A line starting with a dot.%';
SQL
)" = 1
    printf 'Native SMTP negotiated STARTTLS, delivered and deduplicated a channel message, and rejected an unrelated address.\n'
)
