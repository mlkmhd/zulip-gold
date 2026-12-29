# Source with native channel email and a disposable TLS mailbox configured.
(
    set -Eeuo pipefail
    trap 'printf "Native IMAP ingress failed at line %s\n" "$LINENO" >&2' ERR
    for attempt in {1..25}; do
        if native poll-channel-email >"$scratch/imap-poll.log" 2>&1; then
            break
        fi
        if [ "$attempt" = 25 ]; then
            cat "$scratch/imap-poll.log" >&2
            exit 1
        fi
        sleep .2
    done
    grep -Fxq 'Delivered channel emails from IMAP: 1' "$scratch/imap-poll.log"
    native poll-channel-email | grep -Fxq 'Delivered channel emails from IMAP: 0'
    test "$(query <<'SQL'
SELECT count(*) FROM zulip.zerver_message
WHERE subject='IMAP ingress fixture' AND content LIKE '%Arrived through a polled mailbox.%';
SQL
)" = 1
    test "$(query -c "SELECT count(*) FROM zulip.zerver_message WHERE subject='Unrelated mailbox message'")" = 0
    printf 'Native IMAP delivered the envelope recipient header once and left no pending fixture messages.\n'
)
