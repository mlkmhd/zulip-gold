#!/bin/bash
# Exercise authorization-code sign-in against a disposable HTTPS provider.
set -Eeuo pipefail
umask 077

origin=${1:?Pass the HTTPS organization origin}
certificate=${2:?Pass the trusted server certificate or CA bundle}
owner=${3:?Pass the existing account email}
provider=${4:?Pass the disposable provider directory}
if [[ ! $origin =~ ^https://([a-z0-9.-]+)(:([0-9]+))?$ ]]; then
    echo 'Expected a canonical HTTPS origin' >&2
    exit 1
fi
host=${BASH_REMATCH[1]}
port=${BASH_REMATCH[3]:-443}
issuer=$(jq -er '.issuer | select(startswith("https://"))' "$provider/public/openid-configuration.json")
identity_provider=${5:-oidc}
identity_mode=${6:-email}
case "$identity_provider" in
    oidc)
        title='OpenID Connect'
        login=/accounts/login/social/oidc/fixture
        callback=/complete/oidc/
        flow_cookie=__Host-zulip-oidc
        ;;
    google)
        title=Google
        login=/accounts/login/social/google
        callback=/complete/google/
        flow_cookie=__Host-zulip-google
        ;;
    *) echo 'Expected the oidc or google provider' >&2; exit 1 ;;
esac
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
trap 'printf "Native %s check failed at line %s\n" "$title" "$LINENO" >&2' ERR

request() {
    local expected=$1 path=$2 status
    shift 2
    status=$(curl --silent --show-error --max-time 60 --noproxy '*' \
        --cacert "$certificate" --resolve "$host:$port:127.0.0.1" \
        --output "$scratch/body" --dump-header "$scratch/headers" --write-out '%{http_code}' \
        "$@" "$origin$path")
    if [ "$status" != "$expected" ]; then
        printf 'Expected HTTP %s, received %s for %s\n' "$expected" "$status" "$path" >&2
        return 1
    fi
}

url_parameter() {
    printf '%s\n' "${1#*\?}" | tr '&' '\n' | sed -n "s/^$2=//p"
}

new_flow() {
    local location
    request 302 "${1:-$login}" --retry 4 --retry-delay 1 --cookie-jar "$scratch/flow" \
        --get --data-urlencode 'next=/#channels' "${@:2}"
    location=$(awk 'tolower($1) == "location:" {sub(/\r$/, "", $2); print $2}' "$scratch/headers")
    [[ "$location" == "$issuer/authorize?"* ]]
    test "$(url_parameter "$location" code_challenge_method)" = S256
    test "$(url_parameter "$location" response_type)" = code
    test "${#location}" -gt 100
    state=$(url_parameter "$location" state)
    nonce=$(url_parameter "$location" nonce)
    [[ "$state" =~ ^[A-Za-z0-9_-]{22,128}$ && "$nonce" =~ ^[A-Za-z0-9_-]{22,128}$ ]]
    grep -qi '^cache-control: no-store' "$scratch/headers"
    grep -qi '^referrer-policy: no-referrer' "$scratch/headers"
    grep -qi "^set-cookie: $flow_cookie=.*path=/.*secure.*httponly.*samesite=lax" "$scratch/headers"
}

base64url() {
    openssl base64 -A | tr '+/' '-_' | tr -d '='
}

issue_token() {
    local signed token now
    now=$(date +%s)
    signed=$(printf '%s' '{"alg":"RS256","kid":"fixture"}' | base64url).$(
        jq -cn --arg issuer "$issuer" --arg nonce "$1" --arg email "${4:-$owner}" \
            --arg subject "${5:-fixture-subject}" --arg audience "${3:-zulip-native-fixture}" --argjson now "$now" --argjson verified "$2" '{
                iss:$issuer, sub:$subject, aud:$audience,
                iat:$now, exp:($now + 180), nonce:$nonce, email:$email
            } + if $verified == null then {} else {email_verified:$verified} end' | base64url
    )
    token=$signed.$(printf '%s' "$signed" | openssl dgst -sha256 -sign "$provider/signing.pem" | base64url)
    jq -n --arg token "$token" '{access_token:"fixture-access", token_type:"Bearer", id_token:$token}' \
        >"$provider/public/token.tmp"
    chmod 644 "$provider/public/token.tmp"
    mv "$provider/public/token.tmp" "$provider/public/token-response.json"
}

if [[ "$identity_mode" = social-invite || "$identity_mode" = email-invite ]]; then
    invitation=${7:?Pass the invitation key}
    register="/accounts/register/social/${login#/accounts/login/social/}"
    flavor=${8:-guest}
    request 404 /register/
    if [ "$identity_mode" = email-invite ]; then
        subject="email-invite-$flavor"
        new_email="social-email-invite-$flavor@example.test"
        new_flow
        acceptance="/accounts/do_confirm/$invitation"
    else
        subject="invite-$flavor"
        new_email="social-invite-$flavor@example.test"
        new_flow "$register"
        acceptance="/join/$invitation/"
    fi
    issue_token "$nonce" true zulip-native-fixture "$new_email" "$subject"
    request 403 "$callback" --cookie "$scratch/flow" \
        --get --data-urlencode code=fixture --data-urlencode "state=$state"
    if [ "$identity_mode" = email-invite ]; then
        request 302 "$acceptance" --cookie-jar "$scratch/email-invite"
        request 200 /accounts/finish-registration/ --cookie "$scratch/email-invite"
        grep -Fq "href=\"$register\"" "$scratch/body"
        new_flow "$register"
        revoke_path="/api/v1/invites/${9:-0}"
    else
        request 200 "$acceptance"
        grep -Fq "href=\"$register?multiuse_object_key=$invitation\"" "$scratch/body"
        new_flow "$register" --data-urlencode "multiuse_object_key=$invitation"
        revoke_path="/api/v1/invites/multiuse/${9:-0}"
    fi
    issue_token "$nonce" true zulip-native-fixture "$new_email" "$subject"
    request 302 "$callback" --cookie "$scratch/flow" --cookie-jar "$scratch/signup" \
        --get --data-urlencode code=fixture --data-urlencode "state=$state"
    grep -Fqi 'Location: /accounts/finish-registration/' "$scratch/headers"
    request 200 /accounts/finish-registration/ --cookie "$scratch/signup" --cookie-jar "$scratch/signup"
    token=$(sed -n 's/.*name="csrfmiddlewaretoken" value="\([A-Za-z0-9]*\)".*/\1/p' "$scratch/body")
    test "${#token}" = 64
    expected=302
    if [ "${8:-}" = revoked ]; then
        request 200 "$revoke_path" \
            --config "${10:?Pass the disposable owner credentials file}" --request DELETE
        expected=400
    fi
    request "$expected" /accounts/finish-registration/ --cookie "$scratch/signup" --cookie-jar "$scratch/created" \
        --header "Origin: $origin" --data-urlencode "csrfmiddlewaretoken=$token" \
        --data-urlencode 'full_name=Invited Guest'
    if [ "$expected" = 302 ]; then
        request 200 /json/users/me --cookie "$scratch/created"
        jq -e --arg email "$new_email" '.delivery_email==$email and .role==600' "$scratch/body" >/dev/null
        printf '%s registered a guest through the %s flow.\n' "$title" "$identity_mode"
    else
        request 400 "$acceptance"
        printf '%s rejected a registration when its invitation was revoked.\n' "$title"
    fi
    exit
fi

request 200 /login/
grep -Fq "href=\"$login\"" "$scratch/body"
new_flow
issue_token extra-"$nonce" true
request 400 "$callback" --cookie "$scratch/flow" \
    --get --data-urlencode code=fixture --data-urlencode "state=$state"
test "$(jq -er .msg "$scratch/body")" = "Invalid $title sign-in"

new_flow
issue_token "$nonce" false
request 400 "$callback" --cookie "$scratch/flow" \
    --get --data-urlencode code=fixture --data-urlencode "state=$state"

if [ "$identity_provider" = google ]; then
    new_flow
    issue_token "$nonce" null
    request 400 "$callback" --cookie "$scratch/flow" \
        --get --data-urlencode code=fixture --data-urlencode "state=$state"
    test "$(jq -er .msg "$scratch/body")" = 'Invalid Google sign-in'
    new_flow
    issue_token "$nonce" true zulip-native-fixture unknown-google-account@example.test
    request 403 "$callback" --cookie "$scratch/flow" \
        --get --data-urlencode code=fixture --data-urlencode "state=$state"
    test "$(jq -er .msg "$scratch/body")" = 'An active account is required for Google sign-in.'
fi

new_flow
issue_token "$nonce" true other-client
request 400 "$callback" --cookie "$scratch/flow" \
    --get --data-urlencode code=fixture --data-urlencode "state=$state"

new_flow
issue_token "$nonce" true
request 400 "$callback" --get --data-urlencode code=fixture --data-urlencode "state=$state"
request 302 "$callback" --cookie "$scratch/flow" --cookie-jar "$scratch/session" \
    --get --data-urlencode code=fixture --data-urlencode "state=$state" --data-urlencode "iss=$issuer"
grep -Fqi "Location: $origin/#channels" "$scratch/headers"
grep -qi '^cache-control: no-store' "$scratch/headers"
grep -qi '^set-cookie: __Host-zulip-session=.*httponly.*path=/.*samesite=lax.*secure' "$scratch/headers"
request 400 "$callback" --cookie "$scratch/flow" \
    --get --data-urlencode code=fixture --data-urlencode "state=$state"
request 200 /json/users/me/alert_words --cookie "$scratch/session" --header 'X-Requested-With: XMLHttpRequest'
jq -e '.result == "success"' "$scratch/body" >/dev/null
request 200 /json/users/me --cookie "$scratch/session"
user=$(jq -er '.user_id | numbers' "$scratch/body")
csrf=$(awk '$6 == "__Host-zulip-csrf" { print $7 }' "$scratch/session")
test "${#csrf}" = 32
request 302 /accounts/logout/ --cookie "$scratch/session" --header "Origin: $origin" \
    --data-urlencode "csrfmiddlewaretoken=$csrf"
request 401 /json/users/me/alert_words --cookie "$scratch/session" --header 'X-Requested-With: XMLHttpRequest'
printf 'Native HTTPS verified %s login, consumed callback state, and revoked the browser session.\n' "$title"

if [[ "$identity_mode" = linked || "$identity_mode" = linked-signup ]]; then
    test "$identity_provider" = oidc
    new_flow
    issue_token "$nonce" true
    request 302 "$callback" --cookie "$scratch/flow" --cookie-jar "$scratch/session" \
        --get --data-urlencode code=fixture --data-urlencode "state=$state"
    request 200 /json/users/me --cookie "$scratch/session"
    user=$(jq -er '.user_id | numbers' "$scratch/body")
    alias=$(jq -er '.email | strings' "$scratch/body")
    new_email=changed-oidc-fixture@example.test
    if [ "$alias" = "$owner" ]; then expected_email=$new_email; else expected_email=$alias; fi

    new_flow
    issue_token "$nonce" true zulip-native-fixture "$new_email"
    request 302 "$callback" --cookie "$scratch/flow" --cookie-jar "$scratch/session" \
        --get --data-urlencode code=fixture --data-urlencode "state=$state"
    request 200 /json/users/me --cookie "$scratch/session"
    jq -e --argjson user "$user" --arg email "$new_email" --arg profile "$expected_email" \
        '.user_id == $user and .delivery_email == $email and .email == $profile' "$scratch/body" >/dev/null

    new_flow
    issue_token "$nonce" true zulip-native-fixture "$new_email" different-fixture-subject
    request 403 "$callback" --cookie "$scratch/flow" \
        --get --data-urlencode code=fixture --data-urlencode "state=$state"
    if grep -qi '^set-cookie: __Host-zulip-session=' "$scratch/headers"; then exit 1; fi

    new_flow
    issue_token "$nonce" true
    request 302 "$callback" --cookie "$scratch/flow" --cookie-jar "$scratch/session" \
        --get --data-urlencode code=fixture --data-urlencode "state=$state"
    request 200 /json/users/me --cookie "$scratch/session"
    jq -e --argjson user "$user" --arg email "$owner" --arg profile "$alias" \
        '.user_id == $user and .delivery_email == $email and .email == $profile' "$scratch/body" >/dev/null
    printf 'OpenID Connect kept the same account as its email changed and rejected a conflicting subject.\n'
fi

if [[ "$identity_mode" = linked-signup || "$identity_mode" = google-signup ]]; then
    if [ "$identity_mode" = google-signup ]; then
        register=/accounts/register/social/google
        new_email=google-signup-fixture@example.test
        new_name='Google Member'
    else
        register=/accounts/register/social/oidc/fixture
        new_email=oidc-signup-fixture@example.test
        new_name='OIDC Member'
    fi
    request 200 /register/
    grep -Fq "href=\"$register\"" "$scratch/body"
    if [ "$identity_mode" = google-signup ]; then
        new_flow "$register"
        issue_token "$nonce" null zulip-native-fixture "$new_email" new-fixture-subject
        request 400 "$callback" --cookie "$scratch/flow" \
            --get --data-urlencode code=fixture --data-urlencode "state=$state"
    fi
    new_flow "$register"
    issue_token "$nonce" true zulip-native-fixture "$new_email" new-fixture-subject
    request 302 "$callback" --cookie "$scratch/flow" --cookie-jar "$scratch/signup" \
        --get --data-urlencode code=fixture --data-urlencode "state=$state"
    grep -Fqi 'Location: /accounts/finish-registration/' "$scratch/headers"
    request 200 /accounts/finish-registration/ --cookie "$scratch/signup" --cookie-jar "$scratch/signup"
    ! grep -Fq 'type="password"' "$scratch/body"
    token=$(sed -n 's/.*name="csrfmiddlewaretoken" value="\([A-Za-z0-9]*\)".*/\1/p' "$scratch/body")
    test "${#token}" = 64
    request 403 /accounts/finish-registration/ --cookie "$scratch/signup" \
        --data-urlencode "csrfmiddlewaretoken=$token" --data-urlencode "full_name=$new_name"
    request 302 /accounts/finish-registration/ --cookie "$scratch/signup" --cookie-jar "$scratch/created" \
        --header "Origin: $origin" --data-urlencode "csrfmiddlewaretoken=$token" --data-urlencode "full_name=$new_name"
    grep -Fqi "Location: $origin/#channels" "$scratch/headers"
    request 200 /json/users/me --cookie "$scratch/created"
    new_user=$(jq -er --arg email "$new_email" --arg name "$new_name" 'select(.delivery_email==$email and .full_name==$name) | .user_id' "$scratch/body")
    test "$new_user" != "$user"
    request 400 /accounts/finish-registration/ --cookie "$scratch/signup"
    new_flow
    issue_token "$nonce" true zulip-native-fixture "$new_email" new-fixture-subject
    request 302 "$callback" --cookie "$scratch/flow" --cookie-jar "$scratch/created" \
        --get --data-urlencode code=fixture --data-urlencode "state=$state"
    request 200 /json/users/me --cookie "$scratch/created"
    jq -e --argjson id "$new_user" '.user_id == $id' "$scratch/body" >/dev/null
    printf '%s created a passwordless account, preserved the destination, and consumed the signup checkpoint.\n' "$title"
fi
