#!/bin/bash
# Prepare a disposable HTTPS provider for the native GitHub sign-in fixture.
set -Eeuo pipefail
umask 077

directory=${1:?Pass the fixture directory}
policy=${2:?Pass the listener policy path}
origin=${3:?Pass the HTTPS organization origin}
realm=${4:?Pass the database organization ID}
provider=https://github-provider:19444
mkdir -p "$directory"
chmod 711 "$directory"
openssl req -x509 -nodes -newkey rsa:2048 -days 1 -subj '/CN=github-provider' \
    -addext 'subjectAltName=DNS:github-provider' -keyout "$directory/tls-key.pem" \
    -out "$directory/tls.pem" >/dev/null 2>&1
cat >"$directory/emails.json" <<'JSON'
[
    {"email":"owner@example.test","verified":true,"primary":true},
    {"email":"github-alternate@example.test","verified":true,"primary":false},
    {"email":"github-unverified@example.test","verified":false,"primary":false}
]
JSON
chmod 644 "$directory/emails.json"
jq -n --arg url "$provider" --arg org "$origin" --argjson realm "$realm" --rawfile ca "$directory/tls.pem" '{
    provider:{
        authorization_url:($url + "/login/oauth/authorize"), token_url:($url + "/login/oauth/access_token"),
        api_origin:$url, client_id:"zulip-github-fixture", client_secret:"mock-github-secret", provider_ca_pem:$ca,
        organization:"zulip-fixture"
    },
    session:{
        origin:$org, realm_id:$realm, realm_subdomain:"", session_age:3600,
        session_cookie_name:"__Host-zulip-session", csrf_cookie_name:"__Host-zulip-csrf",
        cache_manifest:"/run/zulip-realm-settings-cache.json", session_cache:null, send_login_emails:false
    }
}' >"$policy"
