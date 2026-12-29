#!/bin/bash
set -Eeuo pipefail
umask 077
directory=${1:?Pass a new fixture directory}
origin=${2:?Pass the fixture organization HTTPS origin}
realm=${3:?Pass the fixture organization ID}
mkdir "$directory"
openssl req -x509 -nodes -newkey rsa:2048 -days 1 -subj '/CN=Native SAML fixture' \
    -keyout "$directory/key.pem" -out "$directory/cert.pem" >/dev/null 2>&1
cert=$(openssl x509 -in "$directory/cert.pem" -outform der | openssl base64 -A)
cat >"$directory/idp.xml" <<XML
<md:EntityDescriptor xmlns:md="urn:oasis:names:tc:SAML:2.0:metadata" entityID="https://saml-provider.example.test">
  <md:IDPSSODescriptor protocolSupportEnumeration="urn:oasis:names:tc:SAML:2.0:protocol">
    <md:KeyDescriptor use="signing"><ds:KeyInfo xmlns:ds="http://www.w3.org/2000/09/xmldsig#">
      <ds:X509Data><ds:X509Certificate>$cert</ds:X509Certificate></ds:X509Data>
    </ds:KeyInfo></md:KeyDescriptor>
    <md:SingleSignOnService Binding="urn:oasis:names:tc:SAML:2.0:bindings:HTTP-Redirect" Location="https://saml-provider.example.test/sso"/>
  </md:IDPSSODescriptor>
</md:EntityDescriptor>
XML
jq -n --arg origin "$origin" --argjson realm "$realm" --rawfile metadata "$directory/idp.xml" '{
    idp:"fixture", entity_id:($origin + "/saml/metadata.xml"),
    idp_metadata:$metadata, email_attribute:"fixture-email", permanent_id_attribute:"fixture-id",
    full_name_attribute:"fixture-name",
    session:{
        realm_id:$realm, origin:$origin, realm_subdomain:"", session_age:3600,
        session_cookie_name:"__Host-zulip-session", csrf_cookie_name:"__Host-zulip-csrf",
        cache_manifest:"/run/zulip-realm-settings-cache.json", session_cache:null, send_login_emails:false
    }
}' >"$directory/policy.json"
