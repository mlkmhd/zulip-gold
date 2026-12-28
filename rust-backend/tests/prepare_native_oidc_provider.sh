#!/bin/bash
# Prepare a disposable TLS OpenID Connect provider and a native listener policy.
set -Eeuo pipefail
umask 077

directory=${1:?Pass the fixture directory}
policy=${2:?Pass the listener policy path}
origin=${3:?Pass the HTTPS organization origin}
realm=${4:?Pass the database organization ID}
issuer=https://oidc-provider:19443
mkdir -p "$directory/public"
chmod 711 "$directory"
chmod 755 "$directory/public"
openssl req -x509 -nodes -newkey rsa:2048 -days 1 -subj '/CN=oidc-provider' \
    -addext 'subjectAltName=DNS:oidc-provider' -keyout "$directory/tls-key.pem" \
    -out "$directory/tls.pem" >/dev/null 2>&1
openssl genpkey -algorithm RSA -pkeyopt rsa_keygen_bits:2048 -out "$directory/signing.pem" 2>/dev/null
modulus=$(openssl rsa -in "$directory/signing.pem" -noout -modulus)
encoded_modulus=$(
    hex=${modulus#Modulus=}
    while [ -n "$hex" ]; do
        printf '%b' "\\x${hex:0:2}"
        hex=${hex:2}
    done | openssl base64 -A | tr '+/' '-_' | tr -d '='
)
jq -n --arg modulus "$encoded_modulus" '{
    keys: [{kid:"fixture", kty:"RSA", use:"sig", alg:"RS256", e:"AQAB", n:$modulus}]
}' >"$directory/public/keys.json"
jq -n --arg issuer "$issuer" '{
    issuer:$issuer, authorization_endpoint:($issuer + "/authorize"), token_endpoint:($issuer + "/token"),
    jwks_uri:($issuer + "/keys"), response_types_supported:["code"], subject_types_supported:["public"],
    id_token_signing_alg_values_supported:["RS256"], token_endpoint_auth_methods_supported:["client_secret_basic"],
    code_challenge_methods_supported:["S256"]
}' >"$directory/public/openid-configuration.json"
chmod 644 "$directory/public/"*.json
jq -n --arg issuer "$issuer" --arg org "$origin" --argjson realm "$realm" --rawfile ca "$directory/tls.pem" '{
    idp:"fixture",
    provider:{issuer:$issuer, client_id:"zulip-native-fixture", client_secret:"mock-oidc-secret", provider_ca_pem:$ca},
    session:{
        origin:$org, realm_id:$realm, realm_subdomain:"", session_age:3600,
        session_cookie_name:"__Host-zulip-session", csrf_cookie_name:"__Host-zulip-csrf",
        cache_manifest:"/run/zulip-realm-settings-cache.json", session_cache:null, send_login_emails:false
    }
}' >"$policy"
