#!/bin/bash
# Prepare a disposable HTTPS provider for the native GitLab sign-in fixture.
set -Eeuo pipefail
umask 077

directory=${1:?Pass the fixture directory}
policy=${2:?Pass the listener policy path}
origin=${3:?Pass the HTTPS organization origin}
realm=${4:?Pass the database organization ID}
provider=https://gitlab-provider:19445
mkdir -p "$directory"
chmod 711 "$directory"
openssl req -x509 -nodes -newkey rsa:2048 -days 1 -subj '/CN=gitlab-provider' \
    -addext 'subjectAltName=DNS:gitlab-provider' -keyout "$directory/tls-key.pem" \
    -out "$directory/tls.pem" >/dev/null 2>&1
cat >"$directory/user.json" <<'JSON'
{"email":"owner@example.test","public_email":"unused@example.test","state":"active"}
JSON
chmod 644 "$directory/user.json"
jq -n --arg url "$provider" --arg org "$origin" --argjson realm "$realm" --rawfile ca "$directory/tls.pem" '{
    provider:{
        authorization_url:($url + "/oauth/authorize"), token_url:($url + "/oauth/token"),
        api_origin:$url, client_id:"zulip-gitlab-fixture", client_secret:"mock-gitlab-secret", provider_ca_pem:$ca
    },
    session:{
        origin:$org, realm_id:$realm, realm_subdomain:"", session_age:3600,
        session_cookie_name:"__Host-zulip-session", csrf_cookie_name:"__Host-zulip-csrf",
        cache_manifest:"/run/zulip-realm-settings-cache.json", session_cache:null, send_login_emails:false
    }
}' >"$policy"
