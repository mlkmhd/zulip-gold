#!/bin/bash
# Exercise account creation and password recovery on a disposable native site.
set -Eeuo pipefail
umask 077

source "$(dirname -- "${BASH_SOURCE[0]}")/native_http_requests.sh"

origin=${1:?Pass the HTTPS organization origin}
certificate=${2:?Pass the trusted server certificate}
relay=${3:?Pass the disposable SMTP relay container}
email=${4:?Pass a new test account email}
profile=${5:-}
if [[ ! $origin =~ ^https://([a-z0-9.-]+)(:([0-9]+))?$ ]]; then
    echo 'Expected a canonical HTTPS origin' >&2
    exit 1
fi
host=${BASH_REMATCH[1]}
port=${BASH_REMATCH[3]:-443}
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
trap 'printf "Native email account check failed at line %s\n" "$LINENO" >&2' ERR

request() {
    local expected=$1 actual
    shift
    actual=$(native_test_request "$scratch/headers" "$scratch/body" \
        --silent --show-error --max-time 35 --noproxy '*' \
        --cacert "$certificate" --resolve "$host:$port:127.0.0.1" "$@")
    if [ "$expected" != "$actual" ]; then
        printf 'Expected HTTP %s, received %s\n' "$expected" "$actual" >&2
        return 1
    fi
}

location() {
    awk 'tolower($1) == "location:" {sub(/\r$/, "", $2); print $2}' "$scratch/headers"
}

csrf() {
    sed -n 's/.*name="csrfmiddlewaretoken" value="\([A-Za-z0-9]\{64\}\)".*/\1/p' "$scratch/body"
}

read_email_link() {
    local subject=$1 route=$2 result=$3
    for _ in {1..30}; do
        docker logs "$relay" > "$scratch/mail"
        if python3 - "$scratch/mail" "$origin" "$email" "$subject" "$route" "$result" <<'PYTHON'
import re
import sys
from email import policy
from email.parser import BytesParser
from pathlib import Path

mail, origin, recipient, subject, route, output = sys.argv[1:]
for chunk in reversed(re.split(br"(?m)^(?=From: )", Path(mail).read_bytes())):
    if not chunk:
        continue
    message = BytesParser(policy=policy.default).parsebytes(chunk)
    if message["Subject"] != subject or message["To"].addresses[0].addr_spec != recipient:
        continue
    links = re.findall(re.escape(origin + route) + r"[A-Za-z0-9_-]+(?:/[A-Za-z0-9_-]+)?/?",
                       message.get_content())
    if len(links) == 1:
        Path(output).write_text(f'url = "{links[0]}"\n')
        sys.exit(0)
sys.exit(1)
PYTHON
        then
            return 0
        fi
        sleep 1
    done
    printf 'Missing native email for %s\n' "$subject" >&2
    return 1
}

jar="$scratch/signup.cookies"
touch "$jar"
get=(--cookie "$jar" --cookie-jar "$jar")
post=("${get[@]}" -H "Origin: $origin")
request 200 "$origin/login/"
grep -Fq 'href="/register/"' "$scratch/body"
request 200 "${get[@]}" "$origin/register/"
token=$(csrf)
test "${#token}" = 64
request 403 "${get[@]}" -H 'Origin: https://untrusted.invalid' \
    --data-urlencode "csrfmiddlewaretoken=$token" --data-urlencode "email=$email" "$origin/accounts/home/"
request 302 "${post[@]}" --data-urlencode "csrfmiddlewaretoken=$token" --data-urlencode "email=$email" \
    "$origin/accounts/home/"
test "$(location)" = /accounts/send_confirm/
read_email_link 'Confirm your Zulip email address' /accounts/do_confirm/ "$scratch/signup.link"
request 400 "$origin/accounts/do_confirm/aaaaaaaaaaaaaaaaaaaaaaaa"
request 302 "${get[@]}" --config "$scratch/signup.link"
test "$(location)" = /accounts/finish-registration/
request 200 "${get[@]}" "$origin/accounts/finish-registration/"
token=$(csrf)
test "${#token}" = 64
request 400 "${post[@]}" --data-urlencode "csrfmiddlewaretoken=$token" \
    --data-urlencode 'full_name=کاربر آزمایشی ثبت‌نام' --data-urlencode password=weak \
    "$origin/accounts/finish-registration/"
printf '%s' "$(openssl rand -hex 24)" > "$scratch/password"
request 302 "${post[@]}" --data-urlencode "csrfmiddlewaretoken=$token" \
    --data-urlencode 'full_name=کاربر آزمایشی ثبت‌نام' --data-urlencode "password@$scratch/password" \
    "$origin/accounts/finish-registration/"
test "$(location)" = /
request 200 --cookie "$jar" "$origin/json/users/me"
jq -e --arg email "$email" '.delivery_email == $email and .full_name == "کاربر آزمایشی ثبت‌نام"' \
    "$scratch/body" >/dev/null
if [ "$profile" = generated-avatar ]; then
    avatar=$(jq -er '.avatar_url | select(test("^/user_avatars/[0-9]+/[0-9a-f]{40}\\.png$"))' "$scratch/body")
    request 200 "$origin$avatar"
    cp "$scratch/body" "$scratch/avatar.png"
    request 200 "$origin${avatar%.png}-medium.png"
    cp "$scratch/body" "$scratch/avatar-medium.png"
    python3 - "$scratch/avatar.png" "$scratch/avatar-medium.png" <<'PYTHON'
import sys
from pathlib import Path

for size, filename in zip((100, 500), sys.argv[1:]):
    png = Path(filename).read_bytes()
    assert png[:8] == b"\x89PNG\r\n\x1a\n" and png[12:16] == b"IHDR"
    assert (int.from_bytes(png[16:20], "big"), int.from_bytes(png[20:24], "big")) == (size, size)
PYTHON
    request 200 --data-urlencode "username=$email" --data-urlencode "password@$scratch/password" \
        "$origin/api/v1/fetch_api_key"
    jq -er '"user = \"" + .email + ":" + .api_key + "\""' "$scratch/body" > "$scratch/avatar-auth"
    avatar_auth=(--config "$scratch/avatar-auth")
    avatar_image=$(dirname -- "${BASH_SOURCE[0]}")/../../zerver/tests/images/orientation.jpg
    request 200 "${avatar_auth[@]}" --form "file=@$avatar_image;type=image/jpeg" "$origin/api/v1/users/me/avatar"
    request 200 "${avatar_auth[@]}" --request DELETE "$origin/api/v1/users/me/avatar"
    request 200 "${avatar_auth[@]}" "$origin/api/v1/users/me"
    reset=$(jq -er '.avatar_url | strings' "$scratch/body")
    test "$avatar" != "$reset"
    request 200 "$origin$reset"
    cmp "$scratch/body" "$scratch/avatar.png"
    request 200 "$origin${reset%.png}-medium.png"
    cmp "$scratch/body" "$scratch/avatar-medium.png"
    request 200 "${avatar_auth[@]}" --request DELETE "$origin/api/v1/users/me/avatar"
    request 200 "${avatar_auth[@]}" "$origin/api/v1/users/me"
    jq -e --arg avatar "$reset" '.avatar_url == $avatar' "$scratch/body" >/dev/null
fi
request 400 --config "$scratch/signup.link"

cp "$jar" "$scratch/old.cookies"
request 200 "${get[@]}" "$origin/accounts/password/reset/"
token=$(csrf)
test "${#token}" = 64
request 302 "${post[@]}" --data-urlencode "csrfmiddlewaretoken=$token" --data-urlencode "email=$email" \
    "$origin/accounts/password/reset/"
test "$(location)" = /accounts/password/reset/done/
read_email_link 'Reset your Zulip password' /accounts/password/reset/ "$scratch/reset.link"
request 302 "${get[@]}" --config "$scratch/reset.link"
test "$(location)" = /accounts/password/reset/confirm/
request 200 "${get[@]}" "$origin/accounts/password/reset/confirm/"
token=$(csrf)
test "${#token}" = 64
printf '%s' "$(openssl rand -hex 24)" > "$scratch/replacement-password"
request 302 "${post[@]}" --data-urlencode "csrfmiddlewaretoken=$token" \
    --data-urlencode "new_password1@$scratch/replacement-password" \
    --data-urlencode "new_password2@$scratch/replacement-password" "$origin/accounts/password/reset/confirm/"
test "$(location)" = /accounts/password/done/
request 400 --config "$scratch/reset.link"
request 401 --cookie "$scratch/old.cookies" "$origin/json/direct-message-recipients"
request 401 --data-urlencode "username=$email" --data-urlencode "password@$scratch/password" \
    "$origin/api/v1/fetch_api_key"
request 200 --data-urlencode "username=$email" --data-urlencode "password@$scratch/replacement-password" \
    "$origin/api/v1/fetch_api_key"
jq -e --arg email "$email" '.email == $email and (.api_key | test("^[A-Za-z0-9]{32}$"))' \
    "$scratch/body" >/dev/null
printf 'Native signup and password recovery delivered email, created and recovered the account, and rejected stale links and credentials.\n'

request 200 "${get[@]}" "$origin/login/"
token=$(csrf)
test "${#token}" = 64
request 302 "${post[@]}" --data-urlencode "csrfmiddlewaretoken=$token" \
    --data-urlencode "username=$email" --data-urlencode "password@$scratch/replacement-password" "$origin/login/"
cp "$jar" "$scratch/before-change.cookies"
request 200 "${get[@]}" "$origin/json/users/me"
csrf_cookie=$(awk '$6 == "__Host-zulip-csrf" {print $7}' "$jar")
test -n "$csrf_cookie"
request 401 -H 'X-Requested-With: XMLHttpRequest' --data-urlencode 'password=invalid' "$origin/json/fetch_api_key"
request 403 "${get[@]}" -H "Origin: $origin" --data-urlencode "password@$scratch/replacement-password" \
    "$origin/json/fetch_api_key"
key_request=("${get[@]}" -H "Origin: $origin" -H "X-CSRFToken: $csrf_cookie" "$origin/json/fetch_api_key")
request 400 "${key_request[@]}" --data-urlencode 'password=incorrect'
jq -e '.msg == "Password is incorrect." and (has("api_key") | not)' "$scratch/body" >/dev/null
request 200 "${key_request[@]}" --data-urlencode "password@$scratch/replacement-password"
grep -qi '^cache-control: .*no-store' "$scratch/headers"
jq -e --arg email "$email" '.email == $email and (.api_key | test("^[A-Za-z0-9]{32}$"))' \
    "$scratch/body" >/dev/null
printf '%s' "$(openssl rand -hex 24)" > "$scratch/settings-password"
change=("${post[@]}" --request PATCH "$origin/json/settings")
request 403 "${change[@]}" --data-urlencode "old_password@$scratch/replacement-password" \
    --data-urlencode "new_password@$scratch/settings-password"
change+=(-H "X-CSRFToken: $csrf_cookie")
request 400 "${change[@]}" --data-urlencode 'old_password=incorrect' \
    --data-urlencode "new_password@$scratch/settings-password"
jq -e '.msg == "Wrong password!"' "$scratch/body" >/dev/null
request 400 "${change[@]}" --data-urlencode "old_password@$scratch/replacement-password" \
    --data-urlencode 'new_password=weak'
jq -e '.msg == "New password is too weak!"' "$scratch/body" >/dev/null
request 200 "${change[@]}" --data-urlencode "old_password@$scratch/replacement-password" \
    --data-urlencode "new_password@$scratch/settings-password"
jq -e '.result == "success"' "$scratch/body" >/dev/null
request 200 "${get[@]}" "$origin/json/users/me"
request 401 --cookie "$scratch/before-change.cookies" "$origin/json/users/me"
request 401 --data-urlencode "username=$email" --data-urlencode "password@$scratch/replacement-password" \
    "$origin/api/v1/fetch_api_key"
request 200 --data-urlencode "username=$email" --data-urlencode "password@$scratch/settings-password" \
    "$origin/api/v1/fetch_api_key"
printf 'Native account settings verified the current password, changed the password, and renewed the browser session.\n'
