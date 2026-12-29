#!/bin/bash
set -Eeuo pipefail
umask 077
directory=${1:?Pass a new fixture directory}
server=${2:?Pass the IMAP fixture host}
port=${3:?Pass the IMAP fixture port}
recipient=${4:?Pass the channel email recipient}
mkdir "$directory"
certificate_name="DNS:$server"
if [[ "$server" == 127.0.0.1 ]]; then
    certificate_name="IP:$server"
fi
openssl req -x509 -nodes -newkey rsa:2048 -days 1 -subj "/CN=$server" \
    -addext "subjectAltName=$certificate_name" -keyout "$directory/key.pem" \
    -out "$directory/cert.pem" >/dev/null 2>&1
printf '%s\r\n' 'From: Test Sender <sender@example.test>' "X-Gm-Original-To: <$recipient>" \
    'To: mailbox@example.test' 'Subject: IMAP ingress fixture' 'Content-Type: text/plain' '' \
    'Arrived through a polled mailbox.' >"$directory/delivered.eml"
printf '%s\r\n' 'To: mailbox@example.test' 'Subject: Unrelated mailbox message' '' \
    'No channel recipient.' >"$directory/invalid.eml"
jq -n --arg server "$server" --argjson port "$port" --rawfile ca "$directory/cert.pem" '{
    server:$server,port:$port,username:"fixture",password:"fixture-secret",folder:"INBOX",
    certificate_authority_pem:$ca
}' >"$directory/policy.json"
