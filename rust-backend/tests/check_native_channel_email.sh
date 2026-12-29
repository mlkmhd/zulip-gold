#!/bin/bash
set -Eeuo pipefail
umask 077

source "$(dirname -- "${BASH_SOURCE[0]}")/native_http_requests.sh"

origin=${1:?Pass the HTTPS organization origin}
certificate=${2:?Pass the trusted server certificate}
owner=${3:?Pass the disposable organization owner}
password_file=${4:?Pass the owner password file}
shift 4
attachments=0
if [ "${1:-}" = --attachments ]; then
    attachments=1
    shift
fi
if [[ ! $origin =~ ^https://([a-z0-9.-]+)(:([0-9]+))?$ ]] || [ "$#" -eq 0 ]; then
    echo "Pass a canonical HTTPS origin and channel email delivery command" >&2
    exit 1
fi
host=${BASH_REMATCH[1]}
port=${BASH_REMATCH[3]:-443}
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
trap 'printf "Native channel email check failed at line %s\n" "$LINENO" >&2' ERR

request() {
    local path=$1 status
    shift
    status=$(native_test_request "$scratch/headers" "$scratch/response" \
        --silent --show-error --max-time 35 --noproxy '*' \
        --cacert "$certificate" --resolve "$host:$port:127.0.0.1" "$@" "$origin$path")
    if [ "$status" != 200 ]; then
        printf 'Expected HTTP 200 for %s, received %s\n' "$path" "$status" >&2
        return 1
    fi
    jq -e '.result == "success"' "$scratch/response" >/dev/null
}

printf '%s' "$(cat "$password_file")" >"$scratch/password"
request /api/v1/fetch_api_key --data-urlencode "username=$owner" \
    --data-urlencode "password@$scratch/password" --data-urlencode client=NativeChannelEmail
jq -er '"user = \"" + .email + ":" + .api_key + "\""' "$scratch/response" >"$scratch/auth"
auth=(--config "$scratch/auth")
request /api/v1/users/me "${auth[@]}"
owner_id=$(jq -er '.user_id | numbers' "$scratch/response")
request /api/v1/users/me/subscriptions "${auth[@]}"
channel=$(jq -er '.subscriptions[] | select(.name == "general") | .stream_id' "$scratch/response")
address_path="/api/v1/streams/$channel/email_address"
request "$address_path" "${auth[@]}"
gateway_address=$(jq -er '.email | select(test("^general\\.[a-f0-9]{32}\\.show-sender@inbox\\.example\\.test$"))' "$scratch/response")
rg -qi '^cache-control:.*\bprivate\b' "$scratch/headers"
rg -qi '^cache-control:.*\bno-store\b' "$scratch/headers"
request "$address_path" "${auth[@]}"
test "$gateway_address" = "$(jq -er .email "$scratch/response")"
request "$address_path" "${auth[@]}" --get --data-urlencode "sender_id=$owner_id"
personal_address=$(jq -er .email "$scratch/response")
test "$gateway_address" != "$personal_address"
request /api/v1/register "${auth[@]}" \
    --data-urlencode 'event_types=["message"]' --data-urlencode 'fetch_event_types=[]'
queue=$(jq -er '.queue_id | strings' "$scratch/response")
request_message_events() {
    request /api/v1/events "${auth[@]}" --get \
        --data-urlencode "queue_id=$queue" --data-urlencode 'last_event_id=-1' \
        --data-urlencode 'dont_block=true'
}
make_email() {
    printf '%s %s\r\nFrom: Test Sender <sender@example.test>\r\nSubject: %s\r\n' "$1" "$4" "$2"
    printf 'To: other@example.test\r\nContent-Type: %s\r\n\r\nArrived from a local mail relay.\r\n' "$3"
}
make_email "$gateway_address" 'Re: Gateway email' 'text/plain; charset=utf-8' fixture-001 | "$@"
make_email "$gateway_address" 'Re: Gateway email' 'text/plain; charset=utf-8' fixture-001 | "$@"
make_email "$personal_address" 'Personal email' text/plain fixture-002 | "$@"
{
    printf '%s fixture-html\r\nFrom: Test Sender <sender@example.test>\r\n' "$gateway_address"
    printf 'Subject: HTML email\r\nContent-Type: text/html; charset=utf-8\r\n\r\n'
    printf '<p>Unboxed <strong>HTML email</strong>.</p><div class="gmail_quote">Old quote</div>\r\n'
} | "$@"
for attempt in {1..40}; do
    request_message_events
    if jq -e --argjson owner "$owner_id" '
        any(.events[]; .type == "message"
            and .message.subject == "Gateway email"
            and .message.sender_id != $owner
            and .message.sender_email == "emailgateway@zulip.com"
            and (.message.content | contains("Test Sender")))
        and any(.events[]; .type == "message"
            and .message.subject == "Personal email"
            and .message.sender_id == $owner)
        and any(.events[]; .type == "message"
            and .message.subject == "HTML email"
            and (.message.content | contains("Unboxed"))
            and (.message.content | contains("Old quote") | not))
    ' "$scratch/response" >/dev/null; then
        break
    fi
    if [ "$attempt" -eq 40 ]; then
        jq '[.events[] | {type, subject: .message.subject, sender: .message.sender_id,
            has_sender: (.message.content // "" | contains("Test Sender")),
            has_html_body: (.message.content // "" | contains("Unboxed")),
            has_quote: (.message.content // "" | contains("Old quote"))}]' "$scratch/response" >&2
        exit 1
    fi
    sleep .25
done
if make_email "$gateway_address" 'Unaccepted attachment' $'text/plain\r\nContent-Disposition: attachment' fixture-003 | "$@"; then
    unaccepted=0
else
    unaccepted=$?
fi
if make_email "${gateway_address%@*}@other.example.test" 'Wrong recipient' text/plain fixture-004 | "$@"; then
    wrong_recipient=0
else
    wrong_recipient=$?
fi
test "$unaccepted" = 65
test "$wrong_recipient" = 65
request_message_events
jq -e '[.events[] | select(.type == "message")] | length == 3' "$scratch/response" >/dev/null
message=$(jq -er '.events[] | select(.type == "message" and .message.subject == "Gateway email") | .message.id' "$scratch/response")
html_message=$(jq -er '.events[] | select(.type == "message" and .message.subject == "HTML email") | .message.id' "$scratch/response")
request "/api/v1/messages/$message?apply_markdown=true" "${auth[@]}"
jq -e '.message.content | contains("&lt;<a href=\"mailto:sender@example.test\">sender@example.test</a>&gt;")' \
    "$scratch/response" >/dev/null
request "/api/v1/messages/$html_message?apply_markdown=true" "${auth[@]}"
jq -e '.message.content | contains("<strong>HTML email</strong>") and (contains("Old quote") | not)' \
    "$scratch/response" >/dev/null
printf 'Native channel email delivered plain text and HTML messages through the HTTPS event stream.\n'

if [ "$attachments" = 1 ]; then
    {
        printf '%s fixture-attachments\r\nSubject: Channel email attachments\r\n' "$gateway_address"
        printf 'Content-Type: multipart/mixed; boundary=email-files\r\n\r\n'
        printf '%s\r\n' '--email-files' 'Content-Type: text/plain' '' 'Two documents follow.'
        printf '%s\r\n' '--email-files' 'Content-Type: text/plain' \
            'Content-Disposition: attachment; filename="Meeting Notes.txt"' \
            'Content-Transfer-Encoding: base64' '' 'TmF0aXZlIGVtYWlsIGF0dGFjaG1lbnQuCg=='
        printf '%s\r\n' '--email-files' 'Content-Type: application/octet-stream; name="archive.bin"' \
            'Content-Transfer-Encoding: base64' '' 'AP8QgA==' '--email-files--'
    } >"$scratch/multipart"
    "$@" <"$scratch/multipart"
    "$@" <"$scratch/multipart"
    for attempt in {1..40}; do
        request_message_events
        if jq -e 'any(.events[]; .type == "message"
            and .message.subject == "Channel email attachments")' "$scratch/response" >/dev/null; then
            break
        fi
        sleep .25
    done
    message=$(jq -er '[.events[] | select(.type == "message" and .message.subject == "Channel email attachments")]
        | select(length == 1) | .[0].message.id' "$scratch/response")
    request "/api/v1/messages/$message?apply_markdown=true" "${auth[@]}"
    mapfile -t paths < <(jq -er '.message.content
        | match("/user_uploads/[0-9]+/[a-f0-9]+/[A-Za-z0-9]+/[A-Za-z0-9_.-]+"; "g") | .string' "$scratch/response")
    test "${#paths[@]}" = 2
    for path in "${paths[@]}"; do
        request "/api/v1$path" "${auth[@]}"
        download=$(jq -er '.url | select(startswith("/user_uploads/temporary/"))' "$scratch/response")
        curl --silent --show-error --fail --max-time 20 --noproxy '*' --cacert "$certificate" \
            --resolve "$host:$port:127.0.0.1" "$origin$download" >"$scratch/${path##*/}"
    done
    printf 'Native email attachment.\n' | cmp - "$scratch/Meeting-Notes.txt"
    printf 'AP8QgA==' | base64 --decode | cmp - "$scratch/archive.bin"
    printf 'Native channel email linked two attachments and served their original bytes over HTTPS.\n'
fi
