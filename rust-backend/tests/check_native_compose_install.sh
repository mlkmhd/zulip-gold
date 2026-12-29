#!/bin/bash
# Exercise the installer and the combined native profile with disposable data.
set -Eeuo pipefail
umask 077

repository=$(CDPATH='' cd -- "$(dirname -- "$0")/../.." && pwd)
binaries=$(realpath "${1:?Pass the directory of native binaries}")
dictionaries=$(realpath "${2:?Pass the Hunspell directory}")
cd "$repository"
source rust-backend/tests/native_http_requests.sh
scratch=$(mktemp -d)
export ZULIP_NATIVE_FILES="$scratch/runtime"
id=${scratch##*.}
export COMPOSE_PROJECT_NAME="zulip-native-fixture-${id,,}"
export ZULIP_NATIVE_HOST=example.test
export ZULIP_NATIVE_ENABLE_ATTACHMENTS=1
export ZULIP_NATIVE_ENABLE_BROWSER_TWO_FACTOR=1
export ZULIP_NATIVE_PORT=${ZULIP_NATIVE_TEST_HTTP_PORT:-18119}
export ZULIP_NATIVE_HTTPS_PORT=${ZULIP_NATIVE_TEST_HTTPS_PORT:-18460}
export ZULIP_NATIVE_BROWSER_ORIGIN="https://$ZULIP_NATIVE_HOST:$ZULIP_NATIVE_HTTPS_PORT"
export COMPOSE_FILE=rust-backend/staging/native/compose.yaml:rust-backend/staging/native/compose.password-auth.yaml:rust-backend/staging/native/compose.browser-auth.yaml:rust-backend/staging/native/compose.messaging-read.yaml:rust-backend/staging/native/compose.messaging-write.yaml:rust-backend/staging/native/compose.messaging-events.yaml:rust-backend/staging/native/compose.search-worker.yaml
COMPOSE_FILE+=:rust-backend/staging/native/compose.scheduled-worker.yaml
COMPOSE_FILE+=:rust-backend/staging/native/compose.attachments.yaml
docker_socket=${ZULIP_NATIVE_TEST_DOCKER_SOCKET:-/var/run/docker.sock}
relay=
video_provider=
oidc_provider=
github_provider=
gitlab_provider=
summary_provider=
push_test_provider=
webhook_proxy=
website_proxy=
ldap_server=
imap_server=

cleanup() {
    local status=$?
    if [ -n "$webhook_proxy" ]; then
        docker rm -f "$webhook_proxy" >/dev/null || true
    fi
    if [ -n "$website_proxy" ]; then
        docker rm -f "$website_proxy" >/dev/null || true
    fi
    if [ -n "$imap_server" ]; then
        docker rm -f "$imap_server" >/dev/null || true
    fi
    if [ -n "$ldap_server" ]; then
        docker rm -f "$ldap_server" >/dev/null || true
    fi
    if [ -n "$relay" ]; then
        docker rm -f "$relay" >/dev/null || true
    fi
    if [ -n "$video_provider" ]; then
        docker rm -f "$video_provider" >/dev/null || true
    fi
    if [ -n "$github_provider" ]; then
        docker rm -f "$github_provider" >/dev/null || true
    fi
    if [ -n "$gitlab_provider" ]; then
        docker rm -f "$gitlab_provider" >/dev/null || true
    fi
    if [ -n "$oidc_provider" ]; then
        docker rm -f "$oidc_provider" >/dev/null || true
    fi
    if [ -n "$summary_provider" ]; then
        docker rm -f "$summary_provider" >/dev/null || true
    fi
    if [ -n "$push_test_provider" ]; then
        docker rm -f "$push_test_provider" >/dev/null || true
    fi
    if [ -d "$ZULIP_NATIVE_FILES" ]; then
        export ZULIP_NATIVE_MESSAGE_REALM_URLS='{}'
        if [ "$status" -ne 0 ]; then
            docker compose logs --tail=30 >&2 || true
        fi
        docker compose down -v || true
    fi
    rm -rf -- "$scratch"
}
trap cleanup EXIT

if [ -x "$binaries/zulip-native-email-worker" ]; then
    rustc --edition=2024 rust-backend/tests/fixtures/native_smtp.rs -o "$scratch/smtp-fixture"
    mail_checks=$(cargo build --locked --manifest-path rust-backend/Cargo.toml \
        --features native-markdown --example native_mail_checks --message-format json \
        | jq -r 'select(.reason == "compiler-artifact" and .target.name == "native_mail_checks") | .executable')
    test -x "$mail_checks"
fi

docker_client=$(command -v docker)
compose_plugin=$(docker info --format '{{range .ClientInfo.Plugins}}{{if eq .Name "compose"}}{{.Path}}{{end}}{{end}}')
test -x "$compose_plugin"
openssl_bin=$(command -v openssl)
openssl_libraries=()
while read -r library; do
    openssl_libraries+=(--mount "type=bind,src=$library,dst=/stage-libs/${library##*/},readonly")
done < <(ldd "$openssl_bin" | awk '$1 == "libcrypto.so.3" || $1 == "libssl.so.3" {print $3}')
test "${#openssl_libraries[@]}" = 4

native() {
    docker run --rm -i --network none \
        --user "$(id -u):$(id -g)" --group-add "$(stat -c '%g' "$docker_socket")" \
        --workdir "$repository" \
        --mount "type=bind,src=$repository,dst=$repository,readonly" \
        --mount "type=bind,src=$scratch,dst=$scratch" \
        --mount "type=bind,src=$binaries,dst=$binaries,readonly" \
        --mount "type=bind,src=$dictionaries,dst=$dictionaries,readonly" \
        --mount "type=bind,src=$docker_socket,dst=/var/run/docker.sock" \
        --mount "type=bind,src=$docker_client,dst=/usr/local/bin/docker,readonly" \
        --mount "type=bind,src=$compose_plugin,dst=/usr/local/lib/docker/cli-plugins/docker-compose,readonly" \
        --mount "type=bind,src=$openssl_bin,dst=/usr/local/bin/openssl,readonly" \
        --mount type=bind,src=/usr/share/zoneinfo/tzdata.zi,dst=/usr/share/zoneinfo/tzdata.zi,readonly \
        "${openssl_libraries[@]}" \
        --env LD_LIBRARY_PATH=/stage-libs --env DOCKER_HOST=unix:///var/run/docker.sock \
        --env DOCKER_CONFIG=/tmp/native-docker-config \
        --env COMPOSE_PROJECT_NAME --env ZULIP_NATIVE_FILES --env ZULIP_NATIVE_HOST \
        --env ZULIP_NATIVE_ENABLE_WEB_PUBLIC_STREAMS --env ZULIP_NATIVE_ENABLE_ATTACHMENTS --env ZULIP_NATIVE_SCIM_READS_POLICY \
        --env ZULIP_NATIVE_ENABLE_SCIM_PROVISIONING --env ZULIP_NATIVE_ENABLE_SCIM_LIFECYCLE \
        --env ZULIP_NATIVE_ENABLE_SCIM_GROUP_WRITES \
        --env ZULIP_NATIVE_ENABLE_SCIM_PROFILE_NAMES --env ZULIP_NATIVE_ENABLE_SCIM_PROFILE_ROLES \
        --env ZULIP_NATIVE_ENABLE_SCIM_PROFILE_EMAILS \
        --env ZULIP_NATIVE_ENABLE_SCIM_PROFILE_FIELDS \
        --env ZULIP_NATIVE_MAIL_CONFIG --env ZULIP_NATIVE_ACCOUNT_CREATION_CONFIG \
        --env ZULIP_NATIVE_ENABLE_PASSWORD_RECOVERY --env ZULIP_NATIVE_ENABLE_SIGNUP \
        --env ZULIP_NATIVE_ENABLE_WELCOME_EMAILS --env ZULIP_NATIVE_SIGNUP_DOMAIN_CONFIG \
        --env ZULIP_NATIVE_ENABLE_MISSED_EMAIL --env ZULIP_NATIVE_ENABLE_DIGEST_DELIVERY \
        --env ZULIP_NATIVE_ENABLE_DIGEST_ENQUEUE \
        --env ZULIP_NATIVE_INVITATION_CONFIG --env ZULIP_NATIVE_INVITATION_BRANDING_CONFIG \
        --env ZULIP_NATIVE_BROWSER_JWT_POLICY --env ZULIP_NATIVE_ENABLE_API_JWT \
        --env ZULIP_NATIVE_BROWSER_HANDOFF_POLICY --env ZULIP_NATIVE_BROWSER_OIDC_POLICY \
        --env ZULIP_NATIVE_BROWSER_SAML_POLICY \
        --env ZULIP_NATIVE_BROWSER_GITHUB_POLICY --env ZULIP_NATIVE_BROWSER_GITLAB_POLICY --env ZULIP_NATIVE_BROWSER_GOOGLE_POLICY \
        --env ZULIP_NATIVE_VIDEO_CALL_CONFIG --env ZULIP_NATIVE_SUMMARY_POLICY \
        --env ZULIP_NATIVE_PUSH_TEST_POLICY --env ZULIP_NATIVE_REALM_SUBDOMAIN_POLICY \
        --env ZULIP_NATIVE_BROWSER_LDAP_POLICY --env ZULIP_NATIVE_CHANNEL_EMAIL_GATEWAY \
        --env ZULIP_NATIVE_CHANNEL_SMTP_POLICY --env ZULIP_NATIVE_CHANNEL_SMTP_PORT \
        --env ZULIP_NATIVE_CHANNEL_IMAP_POLICY \
        --env ZULIP_NATIVE_WEBSITE_PREVIEW_PROXY --env ZULIP_NATIVE_WEBSITE_MEDIA_POLICY \
        --env ZULIP_NATIVE_BOT_CREATION_CONFIG --env ZULIP_NATIVE_OUTGOING_WEBHOOK_PROXY \
        --env ZULIP_NATIVE_ENABLE_EMBEDDED_BOTS --env ZULIP_NATIVE_ENABLE_BROWSER_TWO_FACTOR \
        --env ZULIP_NATIVE_PORT --env ZULIP_NATIVE_HTTPS_PORT --env ZULIP_NATIVE_BROWSER_ORIGIN \
        debian:trixie-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979 \
        bash -euc '
            for executable in python python2 python3 pypy; do if command -v "$executable"; then exit 1; fi; done
            test -z "$(find /usr/lib /usr/local/lib /stage-libs \( -name "python*" -o -name "libpython*" -o -iname django \) -print -quit)"
            exec scripts/setup/install --native "$@"
        ' bash "$@"
}

query() {
    docker compose exec -T database sh -ec '
        export PGPASSWORD
        PGPASSWORD=$(cat /run/secrets/database_password)
        exec psql -XAtqw -U postgres -d zulip --set=ON_ERROR_STOP=1 "$@"
    ' sh "$@"
}

certificate="$scratch/tls-certificate"
password="$scratch/owner-password"
owner=owner@example.test
openssl req -x509 -nodes -newkey rsa:2048 -days 1 -subj '/CN=example.test' \
    -addext 'subjectAltName=DNS:example.test' -keyout "$scratch/tls-key" -out "$certificate" >/dev/null 2>&1
openssl rand -hex 16 >"$password"
native prepare "$binaries" "$dictionaries" "$certificate" "$scratch/tls-key"
web_package="$scratch/web-package"
mkdir -p "$web_package/templates" "$web_package/static/webpack-bundles"
printf '<!doctype html><script src="/static/webpack-bundles/native-fixture.js"></script>\n' \
    > "$web_package/templates/app.html"
printf '<!doctype html>native classic app fixture\n' > "$web_package/templates/app-classic.html"
printf 'console.log("Native browser assets");\n' > "$web_package/static/webpack-bundles/native-fixture.js"
native install-web-assets "$web_package"
COMPOSE_FILE+=:rust-backend/staging/native/compose.web-assets.yaml
export ZULIP_NATIVE_VIDEO_CALL_CONFIG="$scratch/video-call-config.json"
cp rust-backend/tests/fixtures/native_video_provider.json "$ZULIP_NATIVE_VIDEO_CALL_CONFIG"
chmod 600 "$ZULIP_NATIVE_VIDEO_CALL_CONFIG"
COMPOSE_FILE+=:rust-backend/staging/native/compose.video-calls.yaml
export ZULIP_NATIVE_SUMMARY_POLICY="$scratch/summary-policy.json"
cp rust-backend/tests/fixtures/native_summary_provider.json "$ZULIP_NATIVE_SUMMARY_POLICY"
chmod 600 "$ZULIP_NATIVE_SUMMARY_POLICY"
COMPOSE_FILE+=:rust-backend/staging/native/compose.message-summary.yaml
export ZULIP_NATIVE_REALM_SUBDOMAIN_POLICY="$scratch/realm-subdomain-policy.json"
cp rust-backend/tests/fixtures/native_realm_subdomain_policy.json "$ZULIP_NATIVE_REALM_SUBDOMAIN_POLICY"
COMPOSE_FILE+=:rust-backend/staging/native/compose.realm-subdomain.yaml
native install 'Native Compose fixture' "$owner" 'Fixture Owner' - <"$password"
curl --fail --silent --show-error --max-time 10 --noproxy '*' \
    --cacert "$certificate" --resolve "example.test:$ZULIP_NATIVE_HTTPS_PORT:127.0.0.1" \
    "$ZULIP_NATIVE_BROWSER_ORIGIN/static/webpack-bundles/native-fixture.js" \
    | cmp - "$web_package/static/webpack-bundles/native-fixture.js"
web_release=$(readlink -- "$ZULIP_NATIVE_FILES/web-assets/current")
curl --fail --silent --show-error --max-time 10 --noproxy '*' \
    --cacert "$certificate" --resolve "example.test:$ZULIP_NATIVE_HTTPS_PORT:127.0.0.1" \
    "$ZULIP_NATIVE_BROWSER_ORIGIN/static/native-web/$web_release/webpack-bundles/native-fixture.js" \
    | cmp - "$web_package/static/webpack-bundles/native-fixture.js"

export ZULIP_NATIVE_MESSAGE_REALM_URLS='{}'
owner_query="SELECT u.id || ':' || r.uuid FROM zulip.zerver_userprofile u
    JOIN zulip.zerver_realm r ON r.id = u.realm_id WHERE r.string_id = '' AND u.role = 100"
installed_owner=$(query -c "$owner_query")
test -n "$installed_owner"
native install 'Native Compose fixture' "$owner" 'Fixture Owner' -
test "$(query -c "$owner_query")" = "$installed_owner"

query <<'SQL' >/dev/null
UPDATE zulip.zerver_stream SET subscriber_count = 99999
WHERE name = 'general' AND realm_id = (SELECT id FROM zulip.zerver_realm WHERE string_id='');
SQL
native update-subscriber-counts --realm ''
test "$(query <<'SQL'
SELECT channel.subscriber_count = (
    SELECT count(*) FROM zulip.zerver_subscription AS subscription
    WHERE subscription.recipient_id = channel.recipient_id AND subscription.active AND subscription.is_user_active
) FROM zulip.zerver_stream AS channel JOIN zulip.zerver_realm AS realm ON realm.id = channel.realm_id
WHERE channel.name = 'general' AND realm.string_id = '';
SQL
)" = t

test_arguments=("$ZULIP_NATIVE_BROWSER_ORIGIN" "$certificate" "$owner" "$password")
source rust-backend/tests/check_native_browser_two_factor.sh
source rust-backend/tests/check_native_authenticator_enrollment.sh
source rust-backend/tests/check_native_authenticator_management.sh
source rust-backend/tests/check_native_email_unsubscribe.sh
permalink_transport=(--silent --show-error --max-time 30 --noproxy '*' --cacert "$certificate"
    --resolve "$ZULIP_NATIVE_HOST:$ZULIP_NATIVE_HTTPS_PORT:127.0.0.1")
source rust-backend/tests/check_native_subdomain_availability.sh
permalink_headers="$scratch/permalink-headers"
permalink_body="$scratch/permalink-body"
permalink_location=$(jq -er '."why-service"' zerver/lib/doc_permalinks.json)
for permalink_method in GET HEAD; do
    permalink_args=()
    if [ "$permalink_method" = HEAD ]; then permalink_args+=(--head); fi
    permalink_status=$(native_test_request "$permalink_headers" "$permalink_body" \
        "${permalink_transport[@]}" "${permalink_args[@]}" --cookie 'public-page-fixture=1' \
        "$ZULIP_NATIVE_BROWSER_ORIGIN/doc-permalinks/why-service")
    test "$permalink_status" = 302
    test "$(tr -d '\r' <"$permalink_headers" | sed -n 's/^[Ll]ocation: //p')" = "$permalink_location"
done
permalink_status=$(native_test_request "$permalink_headers" "$permalink_body" \
    "${permalink_transport[@]}" "$ZULIP_NATIVE_BROWSER_ORIGIN/doc-permalinks/unknown-fixture")
test "$permalink_status" = 404
csp_headers="$scratch/csp-headers"
csp_body="$scratch/csp-body"
csp_endpoint="$ZULIP_NATIVE_BROWSER_ORIGIN/report/csp_violations"
csp_status=$(native_test_request "$csp_headers" "$csp_body" "${permalink_transport[@]}" \
    --header 'Content-Type: application/csp-report' --cookie 'public-page-fixture=1' \
    --data-binary '{"document-uri":"https://example.test/native-csp-fixture","blocked-uri":"line\nbreak"}' "$csp_endpoint")
test "$csp_status" = 200
jq -e '.result == "success"' "$csp_body" >/dev/null
csp_status=$(native_test_request "$csp_headers" "$csp_body" "${permalink_transport[@]}" \
    --header 'Content-Type: application/csp-report' --data-binary '[]' "$csp_endpoint")
test "$csp_status" = 400
csp_status=$(native_test_request "$csp_headers" "$csp_body" "${permalink_transport[@]}" "$csp_endpoint")
test "$csp_status" = 405
grep -iq '^allow: POST' "$csp_headers"
docker compose logs --no-color listener | grep -F 'native-csp-fixture' | grep -Fq "blocked URI('line break')"
health_headers="$scratch/health-headers"
health_body="$scratch/health-body"
health_endpoint="$ZULIP_NATIVE_BROWSER_ORIGIN/health"
health_status=$(native_test_request "$health_headers" "$health_body" "${permalink_transport[@]}" \
    --cookie 'public-page-fixture=1' "$health_endpoint")
test "$health_status" = 200
jq -e '.result == "success"' "$health_body" >/dev/null
health_status=$(native_test_request "$health_headers" "$health_body" "${permalink_transport[@]}" \
    --head "$health_endpoint")
test "$health_status" = 200
health_status=$(native_test_request "$health_headers" "$health_body" "${permalink_transport[@]}" \
    --request POST "$health_endpoint")
test "$health_status" = 405
grep -iq '^allow: GET, HEAD' "$health_headers"
health_gateway=$(docker compose ps -q gateway)
docker compose stop message-cache
health_status=$(native_test_request "$health_headers" "$health_body" "${permalink_transport[@]}" "$health_endpoint")
test "$health_status" = 500
jq -e '.code == "SERVER_NOT_READY" and .msg == "Cannot query memcached"' "$health_body" >/dev/null
docker compose up -d --no-deps --no-recreate --wait --wait-timeout 30 message-cache
test "$(docker compose ps -q gateway)" = "$health_gateway"
health_status=$(native_test_request "$health_headers" "$health_body" "${permalink_transport[@]}" "$health_endpoint")
test "$health_status" = 200
query --set=owner="$owner" <<'SQL' >/dev/null
WITH targets AS (
    SELECT id, 'rotation-owner' AS token FROM zulip.zerver_userprofile WHERE delivery_email = :'owner'
    UNION ALL SELECT id, 'rotation-other' FROM (SELECT id FROM zulip.zerver_userprofile WHERE is_bot ORDER BY id LIMIT 1) AS bot
), devices AS (
    INSERT INTO zulip.zerver_device (user_id, push_key_id, push_token_id)
    SELECT id, 424242, 123456 FROM targets
)
INSERT INTO zulip.zerver_pushdevicetoken (user_id, token, kind, last_updated)
SELECT id, token, 1, now() FROM targets;
SQL
bash rust-backend/tests/check_native_api_key_rotation.sh "${test_arguments[@]}"
test "$(query --set=owner="$owner" <<'SQL'
SELECT NOT EXISTS (
    SELECT FROM zulip.zerver_device AS device JOIN zulip.zerver_userprofile AS account ON account.id = device.user_id
    WHERE device.push_key_id = 424242 AND account.delivery_email = :'owner'
) AND EXISTS (
    SELECT FROM zulip.zerver_device AS device JOIN zulip.zerver_userprofile AS account ON account.id = device.user_id
    WHERE device.push_key_id = 424242 AND account.is_bot
) AND NOT EXISTS (SELECT FROM zulip.zerver_pushdevicetoken WHERE token = 'rotation-owner')
  AND EXISTS (SELECT FROM zulip.zerver_pushdevicetoken WHERE token = 'rotation-other')
  AND 1 = (
    SELECT count(*) FROM zulip.zerver_realmauditlog AS audit
    JOIN zulip.zerver_userprofile AS account ON account.id = audit.modified_user_id
    WHERE audit.event_type = 127 AND audit.acting_user_id = account.id AND account.delivery_email = :'owner'
);
SQL
)" = t
query <<'SQL' >/dev/null
DELETE FROM zulip.zerver_pushdevicetoken WHERE token = 'rotation-other';
DELETE FROM zulip.zerver_device WHERE push_key_id = 424242 AND push_token_id = 123456;
SQL
video_candidate="$COMPOSE_PROJECT_NAME-video"
docker run --detach --name "$video_candidate" --network "${COMPOSE_PROJECT_NAME}_default" \
    --network-alias video-provider \
    --mount "type=bind,src=$repository/rust-backend/tests/fixtures/native_video_provider.conf,dst=/etc/nginx/conf.d/default.conf,readonly" \
    nginx:1.28-alpine@sha256:a8b39bd9cf0f83869a2162827a0caf6137ddf759d50a171451b335cecc87d236 >/dev/null
video_provider=$video_candidate
bash rust-backend/tests/check_native_video_calls.sh "${test_arguments[@]}"

summary_candidate="$COMPOSE_PROJECT_NAME-summary"
gateway=$(docker compose ps -q gateway)
docker run --detach --name "$summary_candidate" --network "container:$gateway" \
    --mount "type=bind,src=$repository/rust-backend/tests/fixtures/native_summary_provider.conf,dst=/etc/nginx/conf.d/default.conf,readonly" \
    nginx:1.28-alpine@sha256:a8b39bd9cf0f83869a2162827a0caf6137ddf759d50a171451b335cecc87d236 >/dev/null
summary_provider=$summary_candidate
docker exec "$summary_provider" sh -ec '
    for attempt in $(seq 1 30); do
        if test -s /var/run/nginx.pid; then exit 0; fi
        sleep 1
    done
    exit 1
'
bash rust-backend/tests/check_native_message_summary.sh "${test_arguments[@]}"
test "$(query --set=email="$owner" <<'SQL'
SELECT sum(counts.value)
FROM zulip.analytics_usercount AS counts
JOIN zulip.zerver_userprofile AS account ON account.id = counts.user_id
JOIN zulip.zerver_realm AS realm ON realm.id = account.realm_id
WHERE account.delivery_email = :'email' AND realm.string_id = '' AND counts.property = 'ai_credit_usage::day';
SQL
)" = 35
docker rm -f "$summary_provider" >/dev/null
summary_provider=

bash rust-backend/tests/check_native_messaging_events.sh "${test_arguments[@]}" avatar_fallback

query <rust-backend/tests/seed_native_messaging_read.sql >/dev/null
query <<'SQL' >/dev/null
INSERT INTO zulip.zerver_alertword (word, user_profile_id, realm_id)
SELECT 'event snapshot marker', u.id, u.realm_id
FROM zulip.zerver_userprofile u JOIN zulip.zerver_realm r ON r.id = u.realm_id
WHERE r.string_id = '' AND u.role = 100;
INSERT INTO zulip.zerver_channelfolder
    (realm_id, name, description, rendered_description, date_created, is_archived, creator_id, "order")
SELECT r.id, fixture.name, '', '', clock_timestamp(), fixture.archived, u.id, fixture.position
FROM zulip.zerver_realm r JOIN zulip.zerver_userprofile u ON u.realm_id = r.id
CROSS JOIN (VALUES ('Event fixture folder', false, 1), ('Archived fixture folder', true, 2))
    AS fixture(name, archived, position)
WHERE r.string_id = '' AND u.role = 100;
SQL
bash rust-backend/tests/check_native_browser_auth.sh "${test_arguments[@]}" '' events \
    "$repository/static/images/default-avatar.png"
bash rust-backend/tests/check_native_messaging_events.sh "${test_arguments[@]}"
bash rust-backend/tests/check_native_messaging_events.sh "${test_arguments[@]}" interactions

mute_fixture=$(query <<'SQL'
WITH owner AS MATERIALIZED (
    SELECT u.* FROM zulip.zerver_userprofile u JOIN zulip.zerver_realm r ON r.id = u.realm_id
    WHERE r.string_id = '' AND u.role = 100
), identity AS (
    SELECT nextval('zulip.zerver_userprofile_id_seq')::integer AS id
), inbox AS (
    INSERT INTO zulip.zerver_recipient (type_id, type)
    SELECT id, 1 FROM identity RETURNING id AS recipient_id, type_id AS user_id
), peer AS (
    INSERT INTO zulip.zerver_userprofile
    SELECT profile.* FROM owner CROSS JOIN inbox
    CROSS JOIN LATERAL jsonb_populate_record(NULL::zulip.zerver_userprofile, to_jsonb(owner) || jsonb_build_object(
        'id', inbox.user_id, 'recipient_id', inbox.recipient_id, 'uuid', gen_random_uuid(),
        'email', 'mute-fixture@example.test', 'delivery_email', 'mute-fixture@example.test',
        'api_key', replace(gen_random_uuid()::text, '-', ''), 'full_name', 'Mute fixture user',
        'role', 400, 'is_superuser', false, 'password', '!'
    )) AS profile RETURNING id, realm_id
), sent AS (
    INSERT INTO zulip.zerver_message
        (realm_id, sender_id, recipient_id, sending_client_id, subject, content, rendered_content,
         rendered_content_version, date_sent, has_attachment, has_image, has_link, is_channel_message)
    SELECT peer.realm_id, peer.id, channel.recipient_id, client.id, 'Native mute smoke',
           'Native message before muting', '<p>Native message before muting</p>', 1,
           clock_timestamp(), false, false, false, true
    FROM peer JOIN zulip.zerver_stream channel ON channel.realm_id = peer.realm_id AND channel.name = 'general'
    CROSS JOIN zulip.zerver_client client WHERE client.name = 'website'
    RETURNING id
), receipt AS (
    INSERT INTO zulip.zerver_usermessage (user_profile_id, message_id, flags)
    SELECT owner.id, sent.id, 0 FROM owner CROSS JOIN sent
)
SELECT json_build_object('peer', peer.id, 'message', sent.id) FROM peer CROSS JOIN sent;
SQL
)
bash rust-backend/tests/check_native_messaging_events.sh "${test_arguments[@]}" mute \
    "$(jq -er '.peer' <<<"$mute_fixture")" "$(jq -er '.message' <<<"$mute_fixture")"
bash rust-backend/tests/check_native_messaging_events.sh "${test_arguments[@]}" status \
    "$(jq -er '.peer' <<<"$mute_fixture")"
bash rust-backend/tests/check_native_messaging_events.sh "${test_arguments[@]}" realm_metadata
bash rust-backend/tests/check_native_messaging_events.sh "${test_arguments[@]}" preferences

# The disposable peer has no shared recipients with the owner.
peer_id=$(jq -er '.peer' <<<"$mute_fixture")
directory_guest=$(query --set=peer="$peer_id" <<'SQL'
WITH previous AS MATERIALIZED (
    SELECT r.id, r.can_access_all_users_group_id AS access_group
    FROM zulip.zerver_userprofile u JOIN zulip.zerver_realm r ON r.id = u.realm_id
    WHERE u.id = :peer
), restricted AS (
    UPDATE zulip.zerver_realm r SET can_access_all_users_group_id = g.usergroup_ptr_id
    FROM previous p JOIN zulip.zerver_namedusergroup g ON g.realm_id = p.id
    WHERE r.id = p.id AND g.name = 'role:members' AND g.is_system_group
    RETURNING r.id
), guest AS (
    UPDATE zulip.zerver_userprofile u SET role = 600 FROM restricted r
    WHERE u.id = :peer AND u.realm_id = r.id
    RETURNING u.delivery_email, u.api_key, u.realm_id
)
SELECT json_build_object('email', guest.delivery_email, 'key', guest.api_key,
                         'access_group', previous.access_group)
FROM guest JOIN previous ON guest.realm_id = previous.id;
SQL
)
directory_guest_auth="$scratch/directory-guest-auth"
(umask 077; jq -er '"user = \"" + .email + ":" + .key + "\""' <<<"$directory_guest" > "$directory_guest_auth")
bash rust-backend/tests/check_native_messaging_events.sh "${test_arguments[@]}" directory \
    "$peer_id" "$directory_guest_auth"
query --set=peer="$peer_id" --set=access_group="$(jq -er '.access_group | numbers' <<<"$directory_guest")" <<'SQL' >/dev/null
UPDATE zulip.zerver_realm r SET can_access_all_users_group_id = :access_group
FROM zulip.zerver_userprofile u WHERE u.id = :peer AND u.realm_id = r.id;
UPDATE zulip.zerver_userprofile SET role = 400 WHERE id = :peer;
SQL
bash rust-backend/tests/check_native_messaging_events.sh "${test_arguments[@]}" export_consents \
    "$peer_id" "$directory_guest_auth"
bash rust-backend/tests/check_native_messaging_events.sh "${test_arguments[@]}" read_receipts \
    "$peer_id" "$directory_guest_auth"

query <<'SQL' >/dev/null
WITH realm AS (
    SELECT id FROM zulip.zerver_realm WHERE string_id=''
), added AS (
    INSERT INTO zulip.zerver_defaultstreamgroup (realm_id, name, description)
    SELECT id, 'Native example group', 'Native registration fixture' FROM realm RETURNING id, realm_id
)
INSERT INTO zulip.zerver_defaultstreamgroup_streams (defaultstreamgroup_id, stream_id)
SELECT added.id, s.id FROM added JOIN zulip.zerver_stream s ON s.realm_id = added.realm_id
WHERE s.name = 'general';
SQL
registration_device=$(query --set=owner="$owner" <<'SQL'
INSERT INTO zulip.zerver_device (user_id, push_key_id, push_token_id)
SELECT account.id, 7, 1 FROM zulip.zerver_userprofile AS account
JOIN zulip.zerver_realm AS realm ON realm.id = account.realm_id
WHERE realm.string_id = '' AND account.delivery_email = :'owner' AND account.role = 100
RETURNING id;
SQL
)
[[ "$registration_device" =~ ^[0-9]+$ ]]
bash rust-backend/tests/check_native_messaging_events.sh "${test_arguments[@]}" registration_extras
query --set=device="$registration_device" <<'SQL' >/dev/null
DELETE FROM zulip.zerver_device WHERE id = :device;
SQL
bash rust-backend/tests/check_native_messaging_events.sh "${test_arguments[@]}" realm_bootstrap
bash rust-backend/tests/check_native_messaging_events.sh "${test_arguments[@]}" organization_settings
bash rust-backend/tests/check_native_messaging_events.sh "${test_arguments[@]}" attachments
thumbnail_path=$(query -c "SELECT path_id FROM zulip.zerver_attachment WHERE file_name = 'native-attachment.png'")
test -n "$thumbnail_path"
# Wait for the worker to commit metadata for the PNG uploaded through the API.
variant_query=$(cat <<'SQL'
SELECT v->>'byte_size' FROM zulip.zerver_imageattachment
CROSS JOIN LATERAL jsonb_array_elements(thumbnail_metadata) AS f(v)
WHERE path_id = :'path_id'
  AND v @> '{"extension":"webp","max_width":840,"max_height":560,"animated":false,
             "content_type":"image/webp","width":1,"height":1}';
SQL
)
for _ in {1..30}; do
    thumbnail_size=$(query --set=path_id="$thumbnail_path" <<<"$variant_query")
    if [[ "$thumbnail_size" =~ ^[1-9][0-9]*$ ]]; then
        break
    fi
    sleep 1
done
[[ "$thumbnail_size" =~ ^[1-9][0-9]*$ ]]
query --set=path_id="$thumbnail_path" --file=- <<'SQL' >/dev/null
UPDATE zulip.zerver_imageattachment SET content_type='Image/PNG; name="thumbnail; example.png"'
WHERE path_id=:'path_id';
SQL
bash rust-backend/tests/check_native_messaging_events.sh "${test_arguments[@]}" thumbnail_ready \
    "$thumbnail_path" "$directory_guest_auth"
query --set=path_id="$thumbnail_path" --file=- <<'SQL' >/dev/null
UPDATE zulip.zerver_imageattachment SET content_type='image/png' WHERE path_id=:'path_id';
SQL
stored_thumbnail_file="$scratch/stored-thumbnail.webp"
docker compose exec -T --user nobody listener sh -euc '
    directory="/opt/zulip/native-uploads/files/thumbnail/$1"
    printf "%s\n" "unregistered thumbnail data" >"$directory/840x561.webp"
    cat -- "$directory/840x560.webp"
' sh "$thumbnail_path" >"$stored_thumbnail_file"
test "$(stat -c '%s' "$stored_thumbnail_file")" = "$thumbnail_size"
file --brief --mime-type "$stored_thumbnail_file" | grep -Fxq 'image/webp'
# Keep the original upload and clear the rendered variant of a completed job.
query --set=path_id="$thumbnail_path" --file=- <<'SQL' >/dev/null
UPDATE zulip.zerver_imageattachment SET thumbnail_metadata='[]'::jsonb WHERE path_id=:'path_id';
SQL
docker compose exec -T --user nobody listener rm -- \
    "/opt/zulip/native-uploads/files/thumbnail/$thumbnail_path/840x560.webp"
thumbnail_url="$ZULIP_NATIVE_BROWSER_ORIGIN/user_uploads/thumbnail/$thumbnail_path/840x560.webp"
unauthenticated=$(curl --silent --show-error --max-time 10 --noproxy '*' \
    --cacert "$certificate" --resolve "$ZULIP_NATIVE_HOST:$ZULIP_NATIVE_HTTPS_PORT:127.0.0.1" \
    --output /dev/null --write-out '%{http_code}' "$thumbnail_url")
test "$unauthenticated" = 401
test -z "$(query --set=path_id="$thumbnail_path" <<<"$variant_query")"
bash rust-backend/tests/check_native_browser_auth.sh "${test_arguments[@]}" '' read \
    "$stored_thumbnail_file" "/user_uploads/thumbnail/$thumbnail_path/840x560.webp"
test "$(query --set=path_id="$thumbnail_path" <<<"$variant_query")" = "$thumbnail_size"
printf 'An authorized HTTPS request generated the missing configured thumbnail.\n'
bash rust-backend/tests/check_native_messaging_events.sh "${test_arguments[@]}" thumbnail_jpeg \
    "$repository/zerver/tests/images/orientation.jpg"
message_thumbnail_path=$(query -c "SELECT path_id FROM zulip.zerver_attachment WHERE file_name = 'orientation.jpg'")
test -n "$message_thumbnail_path"
thumbnail_channel=$(query -c "SELECT id FROM zulip.zerver_stream
    WHERE realm_id = (SELECT id FROM zulip.zerver_realm WHERE string_id='') AND name = 'general'")
thumbnail_message=$(bash rust-backend/tests/check_native_messaging_events.sh "${test_arguments[@]}" \
    thumbnail_message_create "$message_thumbnail_path" "$thumbnail_channel")
# Model a message restored with placeholders for an image whose metadata predates the worker.
query --single-transaction --set=path_id="$message_thumbnail_path" --set=message="$thumbnail_message" --file=- <<'SQL' >/dev/null
UPDATE zulip.zerver_imageattachment SET thumbnail_metadata = '[]'::jsonb WHERE path_id = :'path_id';
UPDATE zulip.zerver_message SET rendered_content = format(
    '<p><img alt="Inline" class="inline-image image-loading-placeholder" data-original-src="/user_uploads/%1$s" src="/static/images/loading/loader-black.svg"></p>'
    '<div class="message_inline_image"><a href="/user_uploads/%1$s" title="Linked"><img class="image-loading-placeholder" src="/static/images/loading/loader-black.svg"></a></div>',
    :'path_id'
) WHERE id = :'message'::integer;
SQL
bash rust-backend/tests/check_native_messaging_events.sh "${test_arguments[@]}" thumbnail_message \
    "$message_thumbnail_path" "$thumbnail_message"
bash rust-backend/tests/check_native_messaging_events.sh "${test_arguments[@]}" thumbnail_jpeg \
    "$repository/zerver/tests/images/orientation.jpg" native-corrupt-preview.jpg
corrupt_path=$(query -c "SELECT path_id FROM zulip.zerver_attachment WHERE file_name = 'native-corrupt-preview.jpg'")
corrupt_channel="$thumbnail_channel"
corrupt_message=$(bash rust-backend/tests/check_native_messaging_events.sh "${test_arguments[@]}" \
    thumbnail_message_create "$corrupt_path" "$corrupt_channel")
docker compose exec -T --user nobody listener sh -euc '
    printf "%s\n" "Invalid image contents" >"/opt/zulip/native-uploads/files/$1"
' sh "$corrupt_path"
query --single-transaction --set=path_id="$corrupt_path" --set=message="$corrupt_message" --file=- <<'SQL' >/dev/null
UPDATE zulip.zerver_imageattachment SET thumbnail_metadata = '[]'::jsonb WHERE path_id = :'path_id';
UPDATE zulip.zerver_message SET rendered_content = format(
    '<p><a href="/user_uploads/%1$s">Linked</a><img alt="Inline" class="inline-image image-loading-placeholder" data-original-src="/user_uploads/%1$s" src="/static/images/loading/loader-black.svg"></p>'
    '<div class="message_inline_image"><a href="/user_uploads/%1$s" title="Linked"><img class="image-loading-placeholder" src="/static/images/loading/loader-black.svg"></a></div>',
    :'path_id'
) WHERE id = :'message'::integer;
SQL
bash rust-backend/tests/check_native_messaging_events.sh "${test_arguments[@]}" \
    thumbnail_corrupt "$corrupt_path" "$corrupt_message"
test "$(query --set=path_id="$corrupt_path" --file=- <<'SQL'
SELECT EXISTS (SELECT FROM zulip.zerver_attachment WHERE path_id=:'path_id')
    AND NOT EXISTS (SELECT FROM zulip.zerver_imageattachment WHERE path_id=:'path_id');
SQL
)" = t
bash rust-backend/tests/check_native_messaging_events.sh "${test_arguments[@]}" thumbnail_jpeg \
    "$repository/zerver/tests/images/orientation.jpg" native-message-preview.jpg
send_thumbnail_path=$(query -c "SELECT path_id FROM zulip.zerver_attachment WHERE file_name = 'native-message-preview.jpg'")
test -n "$send_thumbnail_path"
query --single-transaction --set=path_id="$send_thumbnail_path" --file=- <<'SQL' >/dev/null
UPDATE zulip.zerver_imageattachment SET thumbnail_metadata = '[]'::jsonb WHERE path_id = :'path_id';
UPDATE zulip.zerver_realm SET inline_image_preview = true
WHERE id = (SELECT realm_id FROM zulip.zerver_imageattachment WHERE path_id = :'path_id');
SQL
send_thumbnail_message=$(bash rust-backend/tests/check_native_messaging_events.sh "${test_arguments[@]}" \
    thumbnail_message_native "$send_thumbnail_path" "$thumbnail_channel")
test "$(query --set=path_id="$send_thumbnail_path" --set=message="$send_thumbnail_message" --file=- <<'SQL'
SELECT m.has_image AND m.has_attachment
FROM zulip.zerver_message m
JOIN zulip.zerver_attachment_messages link ON link.message_id=m.id
JOIN zulip.zerver_attachment a ON a.id=link.attachment_id
WHERE m.id=:'message'::integer AND a.path_id=:'path_id';
SQL
)" = t
printf 'Native message sending rendered inline and linked attachments and published the completed previews.\n'
query --set=path_id="$send_thumbnail_path" --file=- <<'SQL' >/dev/null
UPDATE zulip.zerver_imageattachment SET thumbnail_metadata = '[]'::jsonb WHERE path_id = :'path_id';
SQL
bash rust-backend/tests/check_native_messaging_events.sh "${test_arguments[@]}" thumbnail_edit_native \
    "$send_thumbnail_path" "$send_thumbnail_message"
test "$(query --set=path_id="$send_thumbnail_path" --set=message="$send_thumbnail_message" --file=- <<'SQL'
SELECT m.has_image AND m.has_attachment AND m.last_edit_time IS NOT NULL
FROM zulip.zerver_message m
JOIN zulip.zerver_attachment_messages link ON link.message_id=m.id
JOIN zulip.zerver_attachment a ON a.id=link.attachment_id
WHERE m.id=:'message'::integer AND a.path_id=:'path_id';
SQL
)" = t
animated_path=$(bash rust-backend/tests/check_native_messaging_events.sh "${test_arguments[@]}" \
    thumbnail_gif "$repository/zerver/tests/images/animated_img.gif")
test "$(query --set=path_id="$animated_path" --file=- <<'SQL'
SELECT frames>1 AND jsonb_array_length(thumbnail_metadata)=2
FROM zulip.zerver_imageattachment WHERE path_id=:'path_id';
SQL
)" = t
docker compose exec -T --user nobody listener sh -euc '
    directory="/opt/zulip/native-uploads/files/thumbnail/$1"
    test -s "$directory/840x560.webp"
    cat -- "$directory/840x560-anim.webp"
' sh "$animated_path" >"$scratch/animated-thumbnail.webp"
file --brief --mime-type "$scratch/animated-thumbnail.webp" | grep -Fxq 'image/webp'
LC_ALL=C grep -aFq ANIM "$scratch/animated-thumbnail.webp"
printf 'Native uploads generated still and animated WebP variants for a GIF.\n'
bash rust-backend/tests/check_native_browser_auth.sh "${test_arguments[@]}" '' read \
    "$scratch/animated-thumbnail.webp" "/user_uploads/thumbnail/$animated_path/840x560-anim.webp"
animated_message_path=$(bash rust-backend/tests/check_native_messaging_events.sh "${test_arguments[@]}" \
    thumbnail_gif "$repository/zerver/tests/images/animated_img.gif" native-animated-message.gif)
query --set=path_id="$animated_message_path" --file=- <<'SQL' >/dev/null
UPDATE zulip.zerver_imageattachment SET thumbnail_metadata = '[]'::jsonb WHERE path_id = :'path_id';
SQL
bash rust-backend/tests/check_native_messaging_events.sh "${test_arguments[@]}" \
    thumbnail_message_native "$animated_message_path" "$thumbnail_channel" -anim >/dev/null
printf 'Native message previews used the animated WebP after GIF processing.\n'
webp_path=$(bash rust-backend/tests/check_native_messaging_events.sh "${test_arguments[@]}" \
    thumbnail_webp "$scratch/animated-thumbnail.webp" native-reuploaded.webp)
test "$(query --set=path_id="$webp_path" --file=- <<'SQL'
SELECT frames>1 AND jsonb_array_length(thumbnail_metadata)=2
FROM zulip.zerver_imageattachment WHERE path_id=:'path_id';
SQL
)" = t
printf 'Native uploads generated still and animated thumbnails for WebP.\n'
tiff_path=$(bash rust-backend/tests/check_native_messaging_events.sh "${test_arguments[@]}" \
    thumbnail_tiff "$repository/zerver/tests/images/img.tif" native-transcode.tiff)
test "$(query --set=path_id="$tiff_path" --file=- <<'SQL'
SELECT frames=1 AND jsonb_array_length(thumbnail_metadata)=2
    AND thumbnail_metadata @> '[{"extension":"webp","max_width":4032,"max_height":3024,"animated":false}]'::jsonb
FROM zulip.zerver_imageattachment WHERE path_id=:'path_id';
SQL
)" = t
docker compose exec -T --user nobody listener cat \
    "/opt/zulip/native-uploads/files/thumbnail/$tiff_path/4032x3024.webp" >"$scratch/transcoded-tiff.webp"
file --brief --mime-type "$scratch/transcoded-tiff.webp" | grep -Fxq 'image/webp'
bash rust-backend/tests/check_native_browser_auth.sh "${test_arguments[@]}" '' read \
    "$scratch/transcoded-tiff.webp" "/user_uploads/thumbnail/$tiff_path/4032x3024.webp"
tiff_message_path=$(bash rust-backend/tests/check_native_messaging_events.sh "${test_arguments[@]}" \
    thumbnail_tiff "$repository/zerver/tests/images/img.tif" native-transcode-message.tiff)
query --set=path_id="$tiff_message_path" --file=- <<'SQL' >/dev/null
UPDATE zulip.zerver_imageattachment SET thumbnail_metadata = '[]'::jsonb WHERE path_id = :'path_id';
SQL
bash rust-backend/tests/check_native_messaging_events.sh "${test_arguments[@]}" thumbnail_message_native \
    "$tiff_message_path" "$thumbnail_channel" '' 4032x3024.webp >/dev/null
printf 'Native TIFF uploads created a WebP preview and supplied a transcoded image in messages.\n'
base64 --decode >"$scratch/source.avif" <<'IMAGE'
AAAAIGZ0eXBhdmlmAAAAAGF2aWZtaWYxbWlhZk1BMUEAAAD5bWV0YQAAAAAAAAAvaGRscgAAAAAA
AAAAcGljdAAAAAAAAAAAAAAAAFBpY3R1cmVIYW5kbGVyAAAAAA5waXRtAAAAAAABAAAAHmlsb2MA
AAAARAAAAQABAAAAAQAAASEAAACOAAAAKGlpbmYAAAAAAAEAAAAaaW5mZQIAAAAAAQAAYXYwMUNv
bG9yAAAAAGppcHJwAAAAS2lwY28AAAAUaXNwZQAAAAAAAAAQAAAAEAAAABBwaXhpAAAAAAMICAgA
AAAMYXYxQ4EgAAAAAAATY29scm5jbHgAAgACAACAAAAAF2lwbWEAAAAAAAAAAQABBAECgwQAAACW
bWRhdAoIOAz/20BDQAgygQEYAAAAUFvgAPPOuMXJe/wJrMfhqmreyCt3zPrd+/tGNZC9L8SIpeT/
qNqxA1VhqptfSKavibd8sxEV31jp0fgaYZE2tA/g71gzMOk5Vgz3DaTyGw9D+SJuNiuS6+xpwO1o
+C0FtEq8T272Zr2T91JbtiRobBogdf4JTgoc6G9UBRA=
IMAGE
base64 --decode >"$scratch/source.heic" <<'IMAGE'
AAAAHGZ0eXBoZWljAAAAAG1pZjFoZWljbWlhZgAAAXxtZXRhAAAAAAAAACFoZGxyAAAAAAAAAABw
aWN0AAAAAAAAAAAAAAAAAAAAACJpbG9jAAAAAERAAAEAAQAAAAABoAABAAAAAAAAADIAAAAjaWlu
ZgAAAAAAAQAAABVpbmZlAgAAAAABAABodmMxAAAAAA5waXRtAAAAAAABAAAA/GlwcnAAAADcaXBj
bwAAAHVodmNDAQNwAAAAkAAAAAAAHvAA/P34+AAADwNgAAEAGEABDAH//wNwAAADAJAAAAMAAAMA
HroCQGEAAQApQgEBA3AAAAMAkAAAAwAAAwAeoCCBBZbqrprm4CGgwIAAAAyAAAADAIRiAAEABkQB
wXPBiQAAABNjb2xybmNseAABAA0ABoAAAAAUaXNwZQAAAAAAAABAAAAAQAAAAChjbGFwAAAAEAAA
AAEAAAAQAAAAAf///9AAAAAC////0AAAAAIAAAAQcGl4aQAAAAADCAgIAAAAGGlwbWEAAAAAAAAA
AQABBYECAwWEAAAAOm1kYXQAAAAuKAGvEyFiY0D4EPdn/xFLB1HiP77senOyEdDA0iCAm0BIk11Q
CxYQgId2pVbc+A==
IMAGE
avif_path=$(bash rust-backend/tests/check_native_messaging_events.sh "${test_arguments[@]}" \
    thumbnail_avif "$scratch/source.avif" native-test.avif)
heic_path=$(bash rust-backend/tests/check_native_messaging_events.sh "${test_arguments[@]}" \
    thumbnail_heic "$scratch/source.heic" native-test.heic)
test "$(query --set=avif_path="$avif_path" --set=heic_path="$heic_path" --file=- <<'SQL'
SELECT count(*) FROM zulip.zerver_imageattachment
WHERE frames=1 AND (
    (path_id=:'avif_path' AND jsonb_array_length(thumbnail_metadata)=1)
    OR (path_id=:'heic_path' AND jsonb_array_length(thumbnail_metadata)=2
        AND thumbnail_metadata @> '[{"extension":"webp","max_width":4032,"max_height":3024,"animated":false}]'::jsonb)
);
SQL
)" = 2
printf 'Native uploads generated a WebP preview for AVIF and a transcoded image for HEIC.\n'
bash rust-backend/tests/check_native_messaging_events.sh "${test_arguments[@]}" channel_icon \
    "$repository/static/images/default-avatar.png" "$directory_guest_auth" \
    "$repository/zerver/tests/images/orientation.jpg"
bash rust-backend/tests/check_native_tus_requests.sh "${test_arguments[@]}" "$directory_guest_auth"
for attachment_name in native-attachment.txt native-attachment.png native-animated.gif native-reuploaded.webp native-transcode.tiff native-test.avif native-test.heic; do
    attachment_id=$(query -c "SELECT id FROM zulip.zerver_attachment WHERE file_name = '$attachment_name'")
    test -n "$attachment_id"
    bash rust-backend/tests/check_native_messaging_events.sh "${test_arguments[@]}" delete_attachment "$attachment_id"
    test "$(query -c "SELECT count(*) FROM zulip.zerver_attachment WHERE id = $attachment_id")" = 0
done
docker compose exec -T listener sh -euc '
    root=/opt/zulip/native-uploads/files
    test ! -e "$root/$1"
    test ! -e "$root/$1.info"
    test ! -e "$root/thumbnail/$1"
    test ! -e "$root/thumbnail/$2"
    test ! -e "$root/thumbnail/$3"
    test ! -e "$root/thumbnail/$4"
' sh "$thumbnail_path" "$animated_path" "$webp_path" "$tiff_path"
default_fixture_channel=$(query -c "SELECT id FROM zulip.zerver_stream
    WHERE realm_id = (SELECT id FROM zulip.zerver_realm WHERE string_id = '') AND name = 'general'")
bash rust-backend/tests/check_native_messaging_events.sh "${test_arguments[@]}" default_channels \
    "$default_fixture_channel"
bash rust-backend/tests/check_native_messaging_events.sh "${test_arguments[@]}" channel_edit \
    "$default_fixture_channel"
bash rust-backend/tests/check_native_messaging_events.sh "${test_arguments[@]}" channel_lifecycle
bash rust-backend/tests/check_native_messaging_events.sh "${test_arguments[@]}" channel_join
bash rust-backend/tests/check_native_messaging_events.sh "${test_arguments[@]}" channel_leave
bash rust-backend/tests/check_native_messaging_events.sh "${test_arguments[@]}" channel_folders
bash rust-backend/tests/check_native_messaging_events.sh "${test_arguments[@]}" user_groups
bash rust-backend/tests/check_native_messaging_events.sh "${test_arguments[@]}" group_membership

bot_members=$(query -c "SELECT least(owner.id, bot.id) || ',' || greatest(owner.id, bot.id)
    FROM zulip.zerver_userprofile owner JOIN zulip.zerver_realm r ON r.id=owner.realm_id
    CROSS JOIN zulip.zerver_userprofile bot WHERE r.string_id='' AND owner.role=100
    AND bot.email='welcome-bot@zulip.com' AND bot.is_bot")
huddle_key=$(printf '%s' "$bot_members" | sha1sum | cut -d' ' -f1)
welcome_fixture=$(query -v huddle_hash="$huddle_key" <rust-backend/tests/seed_native_system_bot_dm.sql)
bash rust-backend/tests/check_native_messaging_events.sh "${test_arguments[@]}" system_bot_dm \
    "$(jq -er '.sender' <<< "$welcome_fixture")" "$(jq -er '.id' <<< "$welcome_fixture")"

activity_query=$(cat <<'SQL'
SELECT count(*) FROM zulip.zerver_useractivityinterval i
JOIN zulip.zerver_userprofile u ON u.id = i.user_profile_id
JOIN zulip.zerver_realm r ON r.id = u.realm_id
WHERE r.string_id = '' AND u.role = 100 AND i."end" - i.start = interval '15 minutes';
SQL
)
activity_intervals=0
for _ in {1..20}; do
    activity_intervals=$(query -c "$activity_query")
    if [ "$activity_intervals" = 1 ]; then break; fi
    sleep 1
done
test "$activity_intervals" = 1

query <<'SQL' >/dev/null
UPDATE zulip.zerver_userprofile SET presence_enabled = false
WHERE role = 100 AND realm_id = (SELECT id FROM zulip.zerver_realm WHERE string_id = '');
DELETE FROM zulip.zerver_userpresence WHERE user_profile_id IN (
    SELECT u.id FROM zulip.zerver_userprofile u JOIN zulip.zerver_realm r ON r.id = u.realm_id
    WHERE r.string_id = '' AND u.role = 100
);
SQL
bash rust-backend/tests/check_native_messaging_events.sh "${test_arguments[@]}" disabled
query <<'SQL' >/dev/null
UPDATE zulip.zerver_userprofile SET presence_enabled = true
WHERE role = 100 AND realm_id = (SELECT id FROM zulip.zerver_realm WHERE string_id = '');
SQL

bash rust-backend/tests/check_native_search_worker.sh "${test_arguments[@]}"

schedule_request() {
    local path=$1 status
    shift
    status=$(native_test_request "$scratch/schedule-headers" "$scratch/schedule-response" \
        --silent --show-error --max-time 35 --noproxy '*' \
        --cacert "$certificate" --resolve "$ZULIP_NATIVE_HOST:$ZULIP_NATIVE_HTTPS_PORT:127.0.0.1" \
        "$@" "$ZULIP_NATIVE_BROWSER_ORIGIN/api/v1/$path") || return
    cat "$scratch/schedule-response"
    [[ $status == 2* ]]
}

printf '%s' "$(cat "$password")" > "$scratch/login-password"
schedule_request fetch_api_key --data-urlencode "username=$owner" --data-urlencode "password@$scratch/login-password" \
    | jq -er --arg owner "$owner" '
        select(.email == $owner and (.api_key | test("^[A-Za-z0-9]{32}$")))
        | "user = \"" + .email + ":" + .api_key + "\""
    ' >"$scratch/schedule-auth"
channel=$(query -c "SELECT s.id FROM zulip.zerver_stream s
    JOIN zulip.zerver_realm r ON r.id = s.realm_id WHERE r.string_id = '' AND s.name = 'general'")
schedule_auth=(--config "$scratch/schedule-auth")
profile_field=$(schedule_request realm/profile_fields "${schedule_auth[@]}" \
    --data-urlencode 'name=Native profile fixture' --data-urlencode field_type=1 | jq -er '.id | numbers')
profile_data=$(jq -cn --argjson field "$profile_field" '[{id:$field,value:"مهندسی نرم‌افزار"}]')
schedule_request users/me/profile_data "${schedule_auth[@]}" --request PATCH --data-urlencode "data=$profile_data" \
    | jq -e '.result == "success"' >/dev/null
[[ "$profile_field" =~ ^[0-9]+$ ]]
test "$(query -c "SELECT value FROM zulip.zerver_customprofilefieldvalue WHERE field_id=$profile_field;")" = 'مهندسی نرم‌افزار'
schedule_request users/me/profile_data "${schedule_auth[@]}" --request DELETE --data-urlencode "data=[$profile_field]" \
    | jq -e '.result == "success"' >/dev/null
test "$(query -c "SELECT count(*) FROM zulip.zerver_customprofilefieldvalue WHERE field_id=$profile_field;")" = 0
schedule_request "realm/profile_fields/$profile_field" "${schedule_auth[@]}" --request DELETE \
    | jq -e '.result == "success"' >/dev/null
schedule_queue=$(schedule_request register "${schedule_auth[@]}" \
    --data-urlencode 'event_types=["scheduled_messages"]' \
    --data-urlencode 'fetch_event_types=["scheduled_messages"]' \
    | jq -er 'select(.last_event_id == -1 and .scheduled_messages == []) | .queue_id | strings')
schedule_cursor=-1
scheduled_notice() {
    local operation=$1
    schedule_request events "${schedule_auth[@]}" --get \
        --data-urlencode "queue_id=$schedule_queue" --data-urlencode "last_event_id=$schedule_cursor" \
        | jq -er --arg operation "$operation" --argjson job "$job" '
            .events[]
            | select(.type == "scheduled_messages" and .op == $operation)
            | select((.scheduled_message_id // .scheduled_message.scheduled_message_id //
                    .scheduled_messages[0].scheduled_message_id) == $job)
            | .id | numbers
        '
}
future=$(($(date +%s) + 3600))
job=$(schedule_request scheduled_messages "${schedule_auth[@]}" \
    --data-urlencode type=channel --data-urlencode "to=$channel" \
    --data-urlencode 'topic=Schedule API fixture' --data-urlencode 'content=Scheduled API message' \
    --data-urlencode "scheduled_delivery_timestamp=$future" | jq -er '.scheduled_message_id | numbers')
schedule_cursor=$(scheduled_notice add)
future=$((future + 60))
schedule_request "scheduled_messages/$job" "${schedule_auth[@]}" --request PATCH \
    --data-urlencode "scheduled_delivery_timestamp=$future" | jq -e '.result == "success"' >/dev/null
schedule_cursor=$(scheduled_notice update)
schedule_request scheduled_messages "${schedule_auth[@]}" \
    | jq -e --argjson job "$job" --argjson future "$future" '
        any(.scheduled_messages[]; .scheduled_message_id == $job
            and .scheduled_delivery_timestamp == $future and .content == "Scheduled API message")
    ' >/dev/null
schedule_request "scheduled_messages/$job" "${schedule_auth[@]}" --request DELETE \
    | jq -e '.result == "success"' >/dev/null
scheduled_notice remove >/dev/null
schedule_request events "${schedule_auth[@]}" --request DELETE --data-urlencode "queue_id=$schedule_queue" \
    | jq -e '.result == "success"' >/dev/null
schedule_request scheduled_messages "${schedule_auth[@]}" \
    | jq -e --argjson job "$job" 'all(.scheduled_messages[]; .scheduled_message_id != $job)' >/dev/null

target=$(query -c "SELECT id FROM zulip.zerver_message WHERE content = 'Native visible message'")
reminder=$(schedule_request reminders "${schedule_auth[@]}" \
    --data-urlencode "message_id=$target" --data-urlencode 'note=Native reminder fixture' \
    --data-urlencode "scheduled_delivery_timestamp=$future" | jq -er '.reminder_id | numbers')
schedule_request reminders "${schedule_auth[@]}" \
    | jq -e --argjson job "$reminder" --argjson target "$target" '
        any(.reminders[]; .reminder_id == $job and .reminder_target_message_id == $target)
    ' >/dev/null
reminder_queue=$(schedule_request register "${schedule_auth[@]}" \
    --data-urlencode 'event_types=["reminders"]' --data-urlencode 'fetch_event_types=["reminders"]' \
    | jq -er --argjson job "$reminder" '
        select(.last_event_id == -1 and any(.reminders[]; .reminder_id == $job)) | .queue_id | strings
    ')

for service in database listener gateway auth-redis auth-broker activity-worker activity-interval-worker message-cache event-notice-worker search-worker scheduled-worker tusd; do
    docker compose exec -T "$service" sh -ec '
        for executable in python python2 python3 pypy; do if command -v "$executable"; then exit 1; fi; done
        for directory in /usr/lib /usr/local/lib /opt; do
            if [ -d "$directory" ]; then
                test -z "$(find "$directory" \( -name "python*" -o -name "libpython*" -o -iname django -o -iname tornado \) -print -quit)"
            fi
        done
    '
done

query <<'SQL' >/dev/null
INSERT INTO zulip.django_session (session_key, session_data, expire_date)
VALUES ('native-worker-expired', 'fixture', now() - interval '1 minute'),
    ('native-worker-live', 'fixture', now() + interval '1 hour');
SQL
expected_subscribers=$(query -c "SELECT count(*) FROM zulip.zerver_subscription AS subscription
    JOIN zulip.zerver_stream AS channel ON channel.recipient_id = subscription.recipient_id
    WHERE channel.id = $channel AND subscription.active AND subscription.is_user_active")
query -c "UPDATE zulip.zerver_stream SET subscriber_count = $expected_subscribers + 10 WHERE id = $channel" >/dev/null
dormant_channel=$(query --set=channel="$channel" <<'SQL'
WITH template AS MATERIALIZED (
    SELECT channel.*, nextval('zulip.zerver_stream_id_seq') AS test_id
    FROM zulip.zerver_stream AS channel WHERE id = :channel
), recipient AS (
    INSERT INTO zulip.zerver_recipient (type, type_id)
    SELECT 2, test_id FROM template RETURNING id
)
INSERT INTO zulip.zerver_stream
SELECT channel.* FROM template CROSS JOIN recipient
CROSS JOIN LATERAL jsonb_populate_record(NULL::zulip.zerver_stream, to_jsonb(template) || jsonb_build_object(
    'id', template.test_id, 'name', 'Native dormant channel fixture', 'recipient_id', recipient.id,
    'is_recently_active', true, 'first_message_id', NULL, 'subscriber_count', 0,
    'invite_only', true, 'history_public_to_subscribers', false, 'is_web_public', false
)) AS channel RETURNING id;
SQL
)
channel_queue=$(schedule_request register "${schedule_auth[@]}" --data-urlencode 'event_types=["stream"]' \
    | jq -er 'select(.last_event_id == -1) | .queue_id | strings')
docker compose restart scheduled-worker
for attempt in $(seq 1 30); do
    sessions=$(query -c "SELECT session_key FROM zulip.django_session
        WHERE session_key IN ('native-worker-expired', 'native-worker-live') ORDER BY session_key")
    subscribers=$(query -c "SELECT subscriber_count FROM zulip.zerver_stream WHERE id = $channel")
    destination_state=$(query -c "SELECT is_recently_active FROM zulip.zerver_stream WHERE id = $dormant_channel")
    if [[ "$sessions" == native-worker-live && "$subscribers" == "$expected_subscribers" && "$destination_state" == f ]]; then
        break
    fi
    sleep 1
done
test "$sessions" = native-worker-live
test "$subscribers" = "$expected_subscribers"
test "$destination_state" = f
for attempt in $(seq 1 30); do
    channel_events=$(schedule_request events "${schedule_auth[@]}" --get \
        --data-urlencode "queue_id=$channel_queue" --data-urlencode 'last_event_id=-1' \
        --data-urlencode 'dont_block=true')
    if jq -e --argjson channel "$dormant_channel" '
        any(.events[]; .type == "stream" and .op == "update"
            and .stream_id == $channel and .property == "is_recently_active" and .value == false)
    ' <<<"$channel_events" >/dev/null; then
        break
    fi
    test "$attempt" -lt 30
    sleep 1
done
schedule_request events "${schedule_auth[@]}" --request DELETE --data-urlencode "queue_id=$channel_queue" \
    | jq -e '.result == "success"' >/dev/null
query --set=channel="$dormant_channel" <<'SQL' >/dev/null
WITH removed AS (
    DELETE FROM zulip.zerver_stream WHERE id = :channel RETURNING recipient_id
)
DELETE FROM zulip.zerver_recipient AS recipient USING removed WHERE recipient.id = removed.recipient_id;
SQL

query <<'SQL' >/dev/null
INSERT INTO zulip.zerver_scheduledmessage
    (sender_id, recipient_id, realm_id, sending_client_id, subject, content, rendered_content,
     scheduled_timestamp, request_timestamp, read_by_sender, delivery_type,
     delivered, failed, has_attachment, stream_id)
SELECT u.id, s.recipient_id, r.id, c.id, 'Native schedule fixture', fixture.content,
    '<p>' || fixture.content || '</p>', now() - fixture.delay, now() - interval '1 day',
    true, 1, false, false, false, s.id
FROM zulip.zerver_realm r
JOIN zulip.zerver_userprofile u ON u.realm_id = r.id AND u.role = 100
JOIN zulip.zerver_stream s ON s.realm_id = r.id AND s.name = 'general'
JOIN zulip.zerver_client c ON c.name = 'website'
CROSS JOIN (VALUES
    (1, 'Expired native scheduled message', interval '15 minutes'),
    (2, 'On-time native scheduled message', interval '1 second')
) AS fixture(position, content, delay)
WHERE r.string_id = ''
ORDER BY fixture.position;
SQL
query --set=reminder="$reminder" --file=- <<'SQL' >/dev/null
UPDATE zulip.zerver_scheduledmessage SET scheduled_timestamp = now() - interval '1 second'
WHERE id = :'reminder'::bigint;
SQL
delivered=
for _ in {1..75}; do
    delivered=$(query -c "
        SELECT count(*) FROM zulip.zerver_scheduledmessage s
        JOIN zulip.zerver_message m ON m.id = s.delivered_message_id
        WHERE s.subject = 'Native schedule fixture' AND s.delivered AND NOT s.failed
          AND s.content = 'On-time native scheduled message' AND s.content = m.content
          AND s.sender_id = m.sender_id AND s.recipient_id = m.recipient_id")
    reminder_delivered=$(
        query --set=reminder="$reminder" --file=- <<'SQL'
SELECT count(*) FROM zulip.zerver_scheduledmessage s
JOIN zulip.zerver_message m ON m.id = s.delivered_message_id
JOIN zulip.zerver_userprofile bot ON bot.id = m.sender_id
WHERE s.id = :'reminder'::bigint AND s.delivered AND NOT s.failed
  AND m.content LIKE '%Native reminder fixture%' AND bot.email = 'notification-bot@zulip.com';
SQL
    )
    if [ "$delivered" = 1 ] && [ "$reminder_delivered" = 1 ]; then
        break
    fi
    sleep 1
done
test "$delivered" = 1
test "$reminder_delivered" = 1
schedule_request events "${schedule_auth[@]}" --get \
    --data-urlencode "queue_id=$reminder_queue" --data-urlencode last_event_id=-1 \
    | jq -e --argjson job "$reminder" '
        any(.events[]; .type == "reminders" and .op == "remove" and .reminder_id == $job)
    ' >/dev/null
schedule_request events "${schedule_auth[@]}" --request DELETE --data-urlencode "queue_id=$reminder_queue" \
    | jq -e '.result == "success"' >/dev/null
test "$(query -c "SELECT count(*) FROM zulip.zerver_message WHERE content = 'Expired native scheduled message'")" = 0

# Use a future API job and advance it through PostgreSQL to exercise native image delivery.
scheduled_image=$(schedule_request scheduled_messages "${schedule_auth[@]}" \
    --data-urlencode type=channel --data-urlencode "to=$channel" \
    --data-urlencode 'topic=Scheduled image preview' \
    --data-urlencode "content=![Scheduled preview](/user_uploads/$send_thumbnail_path)" \
    --data-urlencode "scheduled_delivery_timestamp=$(($(date +%s) + 3600))" \
    | jq -er '.scheduled_message_id | numbers')
query --set=job="$scheduled_image" --file=- <<'SQL' >/dev/null
UPDATE zulip.zerver_scheduledmessage SET scheduled_timestamp=now()-interval '1 second'
WHERE id=:'job'::bigint;
SQL
for _ in {1..60}; do
    scheduled_image_delivered=$(query --set=job="$scheduled_image" --set=path_id="$send_thumbnail_path" --file=- <<'SQL'
SELECT m.has_image AND m.has_attachment AND a.path_id=:'path_id'
       AND position('/user_uploads/thumbnail/' || a.path_id || '/840x560.webp' IN m.rendered_content)>0
FROM zulip.zerver_scheduledmessage s
JOIN zulip.zerver_message m ON m.id=s.delivered_message_id
JOIN zulip.zerver_attachment_messages link ON link.message_id=m.id
JOIN zulip.zerver_attachment a ON a.id=link.attachment_id
WHERE s.id=:'job'::bigint AND s.delivered AND NOT s.failed;
SQL
    )
    if [ "$scheduled_image_delivered" = t ]; then
        break
    fi
    sleep 1
done
test "$scheduled_image_delivered" = t
printf 'Native scheduled delivery preserved the image attachment and its preview.\n'

# Recreate the 0818 schema on this disposable site before exercising the installer upgrade.
docker compose stop listener activity-worker activity-interval-worker event-notice-worker search-worker scheduled-worker
query --single-transaction --file=- <<'SQL' >/dev/null
ALTER TABLE zulip.zerver_stream DROP COLUMN icon_key;
ALTER TABLE zulip.zerver_realm DROP COLUMN enable_reaction_notifications, DROP COLUMN expire_saved_messages;
ALTER TABLE zulip.zerver_userprofile DROP COLUMN web_left_sidebar_show_avatars;
DELETE FROM zulip.django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0819' AND '0822';
SQL
test "$(query -c "SELECT max(substring(name FROM '^[0-9]{4}')) FROM zulip.django_migrations WHERE app = 'zerver'")" = 0818
# Older native installations may lack the directory placeholder asset.
unknown_avatar="$ZULIP_NATIVE_FILES/message-profile/static/images/unknown-user-avatar.png"
rm -- "$unknown_avatar"
native install-binaries "$binaries"
native upgrade
native stop
running_services=$(docker compose ps --status running --services)
test -z "$running_services"
native stop
native start
test -r "$unknown_avatar"
test "$(query -c "$owner_query")" = "$installed_owner"
test "$(query -c "SELECT count(*) FROM zulip.zerver_message WHERE content = 'On-time native scheduled message'")" = 1
test "$(query -c "SELECT max(substring(name FROM '^[0-9]{4}')) FROM zulip.django_migrations WHERE app = 'zerver'")" = 0822
native backup fixture.dump
test -r "$ZULIP_NATIVE_FILES/backups/fixture.dump"
test -s "$ZULIP_NATIVE_FILES/backups/fixture.dump"
test "$(stat -c '%a' "$ZULIP_NATIVE_FILES/backups/fixture.dump")" = 600
if native restore fixture.dump; then
    echo 'Restore unexpectedly accepted the existing database.' >&2
    exit 1
fi

printf 'Recovered native attachment\n' > "$scratch/recovery-attachment.txt"
recovery_attachment=$(schedule_request user_uploads "${schedule_auth[@]}" \
    --form "file=@$scratch/recovery-attachment.txt;type=text/plain" | jq -er '.url | select(startswith("/user_uploads/"))')
avatar_path=$(schedule_request users/me/avatar "${schedule_auth[@]}" \
    --form "file=@$repository/static/images/default-avatar.png;type=image/png" | jq -er '.avatar_url | strings')
for variant in "$avatar_path" "${avatar_path%.png}-medium.png"; do
    curl --silent --show-error --fail --max-time 35 --noproxy '*' \
        --cacert "$certificate" --resolve "$ZULIP_NATIVE_HOST:$ZULIP_NATIVE_HTTPS_PORT:127.0.0.1" \
        "$ZULIP_NATIVE_BROWSER_ORIGIN$variant" > "$scratch/${variant##*/}"
done
file -b "$scratch/${avatar_path##*/}" | grep -q '100 x 100'
avatar_file=${avatar_path##*/}
file -b "$scratch/${avatar_file%.png}-medium.png" | grep -q '500 x 500'
realm_id=$(query -c "SELECT id FROM zulip.zerver_realm WHERE string_id=''")
realm_icon="$repository/static/images/unknown-user-avatar.png"
icon_path=$(schedule_request realm/icon "${schedule_auth[@]}" \
    --form "file=@$repository/zerver/tests/images/orientation.jpg;type=image/jpeg" | jq -er '.icon_url | strings')
[[ "$icon_path" = "/user_avatars/$realm_id/realm/icon.png?version="* ]]
curl --silent --show-error --fail --max-time 35 --noproxy '*' \
    --cacert "$certificate" --resolve "$ZULIP_NATIVE_HOST:$ZULIP_NATIVE_HTTPS_PORT:127.0.0.1" \
    "$ZULIP_NATIVE_BROWSER_ORIGIN$icon_path" > "$scratch/recovery-icon.png"
file -b "$scratch/recovery-icon.png" | grep -q '100 x 100'
printf %s R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7 | base64 --decode > "$scratch/recovery-emoji.gif"
for path in abcdef12.gif still/abcdef12.png; do
    if [[ "$path" = still/* ]]; then
        bytes=$realm_icon
    else
        bytes="$scratch/recovery-emoji.gif"
    fi
    docker compose exec -T --user 65534:65534 listener sh -euc '
        destination="/opt/zulip/native-uploads/user_avatars/$1/emoji/images/$2"
        install -d -m 755 "$(dirname -- "$destination")"
        cat > "$destination"
        chmod 644 "$destination"
    ' sh "$realm_id" "$path" < "$bytes"
done
query --set=realm_id="$realm_id" --set=owner="$owner" <<'SQL' >/dev/null
INSERT INTO zulip.zerver_realmemoji (realm_id, author_id, name, file_name, is_animated, deactivated)
SELECT realm_id,id,'native-recovery-emoji','abcdef12.gif',true,false FROM zulip.zerver_userprofile
WHERE realm_id=:'realm_id' AND delivery_email=:'owner';
SQL
schedule_request realm/emoji/native-fixture-emoji "${schedule_auth[@]}" \
    --form "file=@$repository/static/images/default-avatar.png;type=image/png" \
    | jq -e '.result == "success"' >/dev/null
custom_emoji_path=$(schedule_request realm/emoji "${schedule_auth[@]}" | jq -er '
    .emoji[] | select(.name == "native-fixture-emoji" and (.deactivated | not)) | .source_url
')
[[ "$custom_emoji_path" = "/user_avatars/$realm_id/emoji/images/"*.png ]]
curl --silent --show-error --fail --max-time 35 --noproxy '*' \
    --cacert "$certificate" --resolve "$ZULIP_NATIVE_HOST:$ZULIP_NATIVE_HTTPS_PORT:127.0.0.1" \
    "$ZULIP_NATIVE_BROWSER_ORIGIN$custom_emoji_path" > "$scratch/recovery-custom-emoji.png"
file -b "$scratch/recovery-custom-emoji.png" | grep -q '64 x 64'
mkdir "$ZULIP_NATIVE_FILES/backups/fixture-settings"
printf 'Native settings fixture\n' > "$ZULIP_NATIVE_FILES/backups/fixture-settings/settings.txt"
native backup-site fixture-site.tar.gz fixture-settings
test "$(tar -xOf "$ZULIP_NATIVE_FILES/backups/fixture-site.tar.gz" zulip-backup/settings/settings.txt)" = 'Native settings fixture'

openssl rand -hex 16 >"$scratch/replacement-password"
native set-user-password '' "$owner" - <"$scratch/replacement-password"
printf '%s' "$(cat "$scratch/replacement-password")" > "$scratch/new-login-password"
schedule_request fetch_api_key --data-urlencode "username=$owner" --data-urlencode "password@$scratch/new-login-password" \
    | jq -e --arg owner "$owner" '.result == "success" and .email == $owner' >/dev/null

docker compose down -v
source_runtime="$ZULIP_NATIVE_FILES"
ZULIP_NATIVE_FILES="$scratch/recovery"
native prepare "$binaries" "$dictionaries" "$certificate" "$scratch/tls-key"
native install-web-assets "$web_package"
if cmp -s "$source_runtime/secrets/listener_password" "$ZULIP_NATIVE_FILES/secrets/listener_password"; then
    echo 'Recovery must exercise new service credentials.' >&2
    exit 1
fi
install -m 600 "$source_runtime/backups/fixture-site.tar.gz" "$ZULIP_NATIVE_FILES/backups/fixture-site.tar.gz"
native restore-site fixture-site.tar.gz
native start
test "$(query -c "$owner_query")" = "$installed_owner"
test "$(query -c "SELECT count(*) FROM zulip.zerver_message WHERE content = 'On-time native scheduled message'")" = 1
test "$(query -c "SELECT count(*) FROM zulip.zerver_message m
    JOIN zulip.zerver_userprofile bot ON bot.id = m.sender_id
    WHERE m.content LIKE '%Native reminder fixture%' AND bot.email = 'notification-bot@zulip.com'")" = 1
schedule_request fetch_api_key --data-urlencode "username=$owner" --data-urlencode "password@$scratch/login-password" \
    | jq -e --arg owner "$owner" '.result == "success" and .email == $owner' >/dev/null
curl --silent --show-error --fail --max-time 35 --noproxy '*' \
    --cacert "$certificate" --resolve "$ZULIP_NATIVE_HOST:$ZULIP_NATIVE_HTTPS_PORT:127.0.0.1" \
    "$ZULIP_NATIVE_BROWSER_ORIGIN$icon_path" | cmp - "$scratch/recovery-icon.png"
emoji_state=$(schedule_request register "${schedule_auth[@]}" --data-urlencode 'event_types=["realm_emoji"]')
emoji_queue=$(jq -er '.queue_id | strings' <<< "$emoji_state")
emoji_root="/user_avatars/$realm_id/emoji/images"
jq -e --arg root "$emoji_root" 'any(.realm_emoji[]; .name == "native-recovery-emoji"
    and .source_url == ($root + "/abcdef12.gif") and .still_url == ($root + "/still/abcdef12.png"))' \
    <<< "$emoji_state" >/dev/null
for path in abcdef12.gif still/abcdef12.png; do
    if [[ "$path" = still/* ]]; then
        bytes=$realm_icon
    else
        bytes="$scratch/recovery-emoji.gif"
    fi
    curl --silent --show-error --fail --max-time 35 --noproxy '*' \
        --cacert "$certificate" --resolve "$ZULIP_NATIVE_HOST:$ZULIP_NATIVE_HTTPS_PORT:127.0.0.1" \
        "$ZULIP_NATIVE_BROWSER_ORIGIN$emoji_root/$path" | cmp - "$bytes"
done
schedule_request events "${schedule_auth[@]}" --request DELETE --data-urlencode "queue_id=$emoji_queue" >/dev/null
schedule_request realm/emoji/native-fixture-emoji "${schedule_auth[@]}" --request DELETE \
    | jq -e '.result == "success"' >/dev/null
schedule_request realm/emoji "${schedule_auth[@]}" \
    | jq -e 'any(.emoji[]; .name == "native-fixture-emoji" and .deactivated)' >/dev/null
curl --silent --show-error --fail --max-time 35 --noproxy '*' \
    --cacert "$certificate" --resolve "$ZULIP_NATIVE_HOST:$ZULIP_NATIVE_HTTPS_PORT:127.0.0.1" \
    "$ZULIP_NATIVE_BROWSER_ORIGIN$custom_emoji_path" | cmp - "$scratch/recovery-custom-emoji.png"
restored_avatar=$(schedule_request users/me "${schedule_auth[@]}" | jq -er '.avatar_url | strings')
test "$avatar_path" = "$restored_avatar"
for variant in "$avatar_path" "${avatar_path%.png}-medium.png"; do
    curl --silent --show-error --fail --max-time 35 --noproxy '*' \
        --cacert "$certificate" --resolve "$ZULIP_NATIVE_HOST:$ZULIP_NATIVE_HTTPS_PORT:127.0.0.1" \
        "$ZULIP_NATIVE_BROWSER_ORIGIN$variant" | cmp - "$scratch/${variant##*/}"
done
signed_attachment=$(schedule_request "${recovery_attachment#/}" "${schedule_auth[@]}" | jq -er '.url')
curl --silent --show-error --fail --max-time 35 --noproxy '*' \
    --cacert "$certificate" --resolve "$ZULIP_NATIVE_HOST:$ZULIP_NATIVE_HTTPS_PORT:127.0.0.1" \
    "$ZULIP_NATIVE_BROWSER_ORIGIN$signed_attachment" | cmp - "$scratch/recovery-attachment.txt"
if [ -x "$binaries/zulip-native-email-worker" ]; then
    export ZULIP_NATIVE_MAIL_CONFIG="$scratch/transactional-mail.json"
    export ZULIP_NATIVE_ACCOUNT_CREATION_CONFIG="$ZULIP_NATIVE_FILES/generated-account-policy.${ZULIP_NATIVE_HOST}_${ZULIP_NATIVE_HTTPS_PORT}.json"
    export ZULIP_NATIVE_ENABLE_PASSWORD_RECOVERY=1 ZULIP_NATIVE_ENABLE_SIGNUP=1
    export ZULIP_NATIVE_ENABLE_WELCOME_EMAILS=1 ZULIP_NATIVE_ENABLE_MISSED_EMAIL=1
    export ZULIP_NATIVE_ENABLE_DIGEST_DELIVERY=1
    export ZULIP_NATIVE_SIGNUP_DOMAIN_CONFIG="$scratch/signup-disposable-domains.json"
    export ZULIP_NATIVE_INVITATION_CONFIG="$scratch/invitation-email.json"
    export ZULIP_NATIVE_INVITATION_BRANDING_CONFIG="$scratch/invitation-branding.json"
    cat > "$ZULIP_NATIVE_INVITATION_CONFIG" <<'JSON'
{
  "open_realm_creation": false,
  "development_log_emails": false,
  "corporate_enabled": false,
  "from_address": "account-service@example.test",
  "billing_enabled": false,
  "reserved_system_bot_emails": ["welcome-bot@zulip.com", "notification-bot@zulip.com"],
  "disposable_domains": []
}
JSON
    jq -n --arg origin "$ZULIP_NATIVE_BROWSER_ORIGIN" --arg host "$ZULIP_NATIVE_HOST" '{
        format: 1, zulip_version: "fixture", zulip_merge_base: "fixture", zulip_feature_level: 1,
        push_notifications_enabled: false, root_subdomain_aliases: [], external_providers: [],
        login: {root_landing_page: false, ldap_allows_non_email_usernames: false, methods: []},
        branding: {
            root_domain_uri: $origin, external_host: $host, external_uri_scheme: "https://",
            realm_hosts: {}, markdown_version: 1, default_description: "", web_public_streams_enabled: false,
            limited_plan: 1, enable_gravatar: false, default_icon_url: "/static/images/default-avatar.png"
        }
    }' > "$ZULIP_NATIVE_INVITATION_BRANDING_CONFIG"
    printf '%s\n' '{"domains":["disposable.example.test"]}' > "$ZULIP_NATIVE_SIGNUP_DOMAIN_CONFIG"
    cat > "$ZULIP_NATIVE_MAIL_CONFIG" <<'JSON'
{
  "smtp": {
    "host": "smtp-fixture",
    "port": 19091,
    "hello_name": "example.test",
    "timeout": 10,
    "starttls": false,
    "implicit_tls": false
  },
  "from_address": "account-service@example.test"
}
JSON
    relay_candidate="$COMPOSE_PROJECT_NAME-smtp"
    docker run --detach --name "$relay_candidate" --network "${COMPOSE_PROJECT_NAME}_default" \
        --network-alias smtp-fixture \
        --mount "type=bind,src=$scratch/smtp-fixture,dst=/smtp-fixture,readonly" \
        debian:trixie-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979 \
        /smtp-fixture >/dev/null
    relay=$relay_candidate
    COMPOSE_FILE+=:rust-backend/staging/native/compose.mail-worker.yaml
    COMPOSE_FILE+=:rust-backend/staging/native/compose.account-creation.yaml
    COMPOSE_FILE+=:rust-backend/staging/native/compose.password-recovery.yaml
    COMPOSE_FILE+=:rust-backend/staging/native/compose.signup.yaml
    COMPOSE_FILE+=:rust-backend/staging/native/compose.signup-domains.yaml
    COMPOSE_FILE+=:rust-backend/staging/native/compose.welcome-delivery.yaml
    COMPOSE_FILE+=:rust-backend/staging/native/compose.invitations.yaml
    COMPOSE_FILE+=:rust-backend/staging/native/compose.missed-mail.yaml
    COMPOSE_FILE+=:rust-backend/staging/native/compose.digest-delivery.yaml
    ZULIP_NATIVE_ACCOUNT_CREATION_CONFIG= native start
    test -s "$ZULIP_NATIVE_ACCOUNT_CREATION_CONFIG"
    docker compose exec -T mail-worker sh -ec '
        for executable in python python2 python3 pypy; do if command -v "$executable"; then exit 1; fi; done
    '
    query <<'SQL' >/dev/null
WITH signup_realm AS (
    UPDATE zulip.zerver_realm SET
        invite_required=false, default_avatar_source='J', send_welcome_emails=true,
        emails_restricted_to_domains=false, disallow_disposable_email_addresses=true
    WHERE string_id='' RETURNING id
)
UPDATE zulip.zerver_realmuserdefault SET email_address_visibility=3
FROM signup_realm WHERE realm_id=signup_realm.id;
SQL
    bash rust-backend/tests/check_native_email_signup.sh \
        "$ZULIP_NATIVE_BROWSER_ORIGIN" "$certificate" "$relay" signup@example.test generated-avatar "$mail_checks"

    idle_user=$(query -c "SELECT id FROM zulip.zerver_userprofile WHERE delivery_email='signup@example.test'")
    query --set=user_id="$idle_user" <<'SQL' | jq -er '"user = \"" + .email + ":" + .key + "\""' > "$scratch/idle-auth"
SELECT json_build_object('email',delivery_email,'key',api_key)
FROM zulip.zerver_userprofile WHERE id=:'user_id';
SQL
    idle_auth=(--config "$scratch/idle-auth")
    query --set=user_id="$idle_user" <<'SQL' >/dev/null
UPDATE zulip.zerver_userprofile
SET enable_offline_email_notifications=true, email_notifications_batching_period_seconds=600,
    message_content_in_email_notifications=false
WHERE id=:'user_id';
UPDATE zulip.zerver_userpresence SET last_active_time=now()-interval '1 day'
WHERE user_profile_id=:'user_id';
SQL
    offline_marker="Hidden offline email fixture $(openssl rand -hex 6)"
    offline_message=$(schedule_request messages "${schedule_auth[@]}" \
        --data-urlencode type=direct --data-urlencode "to=[$idle_user]" \
        --data-urlencode "content=$offline_marker" | jq -er '.id | numbers')
    for _ in {1..25}; do
        moved=$(query --set=user_id="$idle_user" --set=message_id="$offline_message" <<'SQL'
UPDATE zulip.zerver_scheduledmessagenotificationemail SET scheduled_timestamp=now()-interval '1 second'
WHERE user_profile_id=:'user_id' AND message_id=:'message_id' AND trigger='direct_message'
RETURNING message_id;
SQL
)
        if [ "$moved" = "$offline_message" ]; then break; fi
        sleep 1
    done
    test "$moved" = "$offline_message"
    for _ in {1..25}; do
        docker logs "$relay" > "$scratch/offline-mail"
        if "$mail_checks" private-message "$scratch/offline-mail" signup@example.test \
            "$offline_message" "$offline_marker"; then
            touch "$scratch/offline-mail-passed"
            break
        else
            status=$?
            if [ "$status" -ne 1 ]; then exit "$status"; fi
        fi
        sleep 1
    done
    test -f "$scratch/offline-mail-passed"
    source rust-backend/tests/check_native_scheduled_digest.sh
    source rust-backend/tests/check_native_rich_digest.sh
    idle_channel=$(schedule_request channels/create "${schedule_auth[@]}" \
        --data-urlencode 'name=Native idle fixture' --data-urlencode 'subscribers=[]' | jq -er '.id | numbers')
    for auth_file in "$scratch/schedule-auth" "$scratch/idle-auth"; do
        schedule_request users/me/subscriptions --config "$auth_file" \
            --data-urlencode 'subscriptions=[{"name":"Native idle fixture"}]' | jq -e '.result == "success"' >/dev/null
    done
    query --set=user_id="$idle_user" --set=channel="$idle_channel" <<'SQL' >/dev/null
UPDATE zulip.zerver_subscription AS subscription SET email_notifications=true
FROM zulip.zerver_stream AS channel WHERE channel.id=:'channel' AND subscription.recipient_id=channel.recipient_id
  AND subscription.user_profile_id=:'user_id';
UPDATE zulip.zerver_userpresence SET last_active_time=now()-interval '1 day'
WHERE user_profile_id=:'user_id';
SQL
    channel_marker="Hidden channel email fixture $(openssl rand -hex 6)"
    channel_message=$(schedule_request messages "${schedule_auth[@]}" \
        --data-urlencode type=channel --data-urlencode "to=$idle_channel" \
        --data-urlencode 'topic=offline channel' --data-urlencode "content=$channel_marker" | jq -er '.id | numbers')
    for _ in {1..25}; do
        moved=$(query --set=user_id="$idle_user" --set=message_id="$channel_message" <<'SQL'
UPDATE zulip.zerver_scheduledmessagenotificationemail SET scheduled_timestamp=now()-interval '1 second'
WHERE user_profile_id=:'user_id' AND message_id=:'message_id' AND trigger='stream_email_notify'
RETURNING message_id;
SQL
)
        if [ "$moved" = "$channel_message" ]; then break; fi
        sleep 1
    done
    test "$moved" = "$channel_message"
    channel_link="$ZULIP_NATIVE_BROWSER_ORIGIN/#narrow/channel/$idle_channel-Native-idle-fixture/topic/offline.20channel/near/$channel_message>"
    for _ in {1..25}; do
        docker logs "$relay" > "$scratch/offline-channel-mail"
        if "$mail_checks" channel-message "$scratch/offline-channel-mail" signup@example.test \
            "$channel_link" "$channel_marker"; then
            touch "$scratch/offline-channel-mail-passed"
            break
        else
            status=$?
            if [ "$status" -ne 1 ]; then exit "$status"; fi
        fi
        sleep 1
    done
    test -f "$scratch/offline-channel-mail-passed"
    watermark=$(query -c 'SELECT max(id) FROM zulip.zerver_message')
    historical_message=$(schedule_request messages "${schedule_auth[@]}" \
        --data-urlencode type=channel --data-urlencode "to=$idle_channel" \
        --data-urlencode 'topic=Returning' --data-urlencode 'content=Stored before the Rust upgrade' | jq -er '.id | numbers')
    # Model an imported channel message for which the old writer deferred an idle user's receipt.
    query --set=user_id="$idle_user" --set=watermark="$watermark" --set=message_id="$historical_message" <<'SQL' >/dev/null
UPDATE zulip.zerver_userprofile SET long_term_idle=true,last_active_message_id=:'watermark' WHERE id=:'user_id';
DELETE FROM zulip.zerver_usermessage WHERE user_profile_id=:'user_id' AND message_id=:'message_id';
SQL
    current_message=$(schedule_request messages "${schedule_auth[@]}" \
        --data-urlencode type=channel --data-urlencode "to=$idle_channel" \
        --data-urlencode 'topic=Returning' --data-urlencode 'content=Sent by Rust while the account was idle' | jq -er '.id | numbers')
    test "$(query --set=user_id="$idle_user" --set=old_id="$historical_message" --set=new_id="$current_message" <<'SQL'
SELECT string_agg(message_id::text, ',' ORDER BY message_id) FROM zulip.zerver_usermessage
WHERE user_profile_id=:'user_id' AND message_id IN (:'old_id', :'new_id') AND flags=0;
SQL
)" = "$current_message"
    for _ in 1 2; do
        idle_queue=$(schedule_request register "${idle_auth[@]}" --data-urlencode 'event_types=["message","update_message_flags"]' \
            | jq -er --argjson old "$historical_message" --argjson new "$current_message" '
                select(.max_message_id >= $new and any(.unread_msgs.streams[];
                    .unread_message_ids | index($old) != null and index($new) != null)) | .queue_id | strings
            ')
        schedule_request events "${idle_auth[@]}" --request DELETE --data-urlencode "queue_id=$idle_queue" >/dev/null
    done
    test "$(query --set=user_id="$idle_user" <<'SQL'
SELECT count(*) FROM zulip.zerver_realmauditlog WHERE modified_user_id=:'user_id' AND event_type=120;
SQL
)" = 1
    test "$(query <<'SQL'
SELECT count(*) FROM zulip.zerver_scheduledemail mail
JOIN zulip.zerver_scheduledemail_users recipient ON recipient.scheduledemail_id=mail.id
JOIN zulip.zerver_userprofile u ON u.id=recipient.userprofile_id
WHERE u.delivery_email='signup@example.test' AND mail.type=1
  AND mail.scheduled_timestamp>statement_timestamp()
  AND mail.data::jsonb->>'template_prefix'='zerver/emails/onboarding_zulip_topics';
SQL
)" = 1
    schedule_request invites "${schedule_auth[@]}" \
        --data-urlencode invitee_emails=invite-reminder@example.test \
        --data-urlencode 'stream_ids=[]' --data-urlencode include_realm_default_subscriptions=true \
        | jq -e '.result == "success"' >/dev/null
    invite=$(schedule_request invites "${schedule_auth[@]}" | jq -er '
        .invites[] | select(.email == "invite-reminder@example.test" and (.is_multiuse | not)) | .id
    ')
    [[ "$invite" =~ ^[0-9]+$ ]]
    schedule_request "invites/$invite/resend" "${schedule_auth[@]}" --data-urlencode client=NativeCompose \
        | jq -e '.result == "success"' >/dev/null
    test "$(query --set=invite_id="$invite" <<'SQL'
SELECT count(*) FROM zulip.zerver_scheduledemail mail
JOIN zulip.confirmation_confirmation c ON c.realm_id=mail.realm_id AND c.type=2 AND c.object_id=:'invite_id'
JOIN zulip.django_content_type t ON t.id=c.content_type_id AND t.app_label='zerver' AND t.model='preregistrationuser'
WHERE mail.address='invite-reminder@example.test' AND mail.type=3
  AND mail.scheduled_timestamp=c.expiry_date-interval '2 days'
  AND c.expiry_date>statement_timestamp()+interval '9 days 23 hours'
  AND c.expiry_date<=statement_timestamp()+interval '10 days 1 minute';
SQL
)" = 1
    schedule_request "invites/$invite" "${schedule_auth[@]}" --request DELETE \
        | jq -e '.result == "success"' >/dev/null
    test "$(query -c "SELECT count(*) FROM zulip.zerver_scheduledemail WHERE type=3 AND address='invite-reminder@example.test';")" = 0
    source rust-backend/tests/check_native_digest_enqueue.sh
fi

jwt_key="$scratch/browser-jwt-key"
openssl rand -hex 32 >"$jwt_key"
export ZULIP_NATIVE_BROWSER_JWT_POLICY="$scratch/browser-jwt-policy.json"
jwt_realm_id=$(query -c "SELECT id FROM zulip.zerver_realm WHERE string_id='';")
jq -n --arg origin "$ZULIP_NATIVE_BROWSER_ORIGIN" --argjson realm "$jwt_realm_id" --rawfile key "$jwt_key" '{
    origin: $origin, realm_id: $realm, realm_subdomain: "", session_age: 3600,
    session_cookie_name: "__Host-zulip-session", csrf_cookie_name: "__Host-zulip-csrf",
    cache_manifest: "/run/zulip-realm-settings-cache.json", session_cache: null,
    jwt_key: ($key | rtrimstr("\n")), send_login_emails: false
}' >"$ZULIP_NATIVE_BROWSER_JWT_POLICY"
COMPOSE_FILE+=:rust-backend/staging/native/compose.browser-jwt.yaml
export ZULIP_NATIVE_ENABLE_API_JWT=1
COMPOSE_FILE+=:rust-backend/staging/native/compose.api-jwt.yaml
export ZULIP_NATIVE_BROWSER_HANDOFF_POLICY="$scratch/browser-handoff-policy.json"
jq 'del(.jwt_key) | .handoff = true' "$ZULIP_NATIVE_BROWSER_JWT_POLICY" >"$ZULIP_NATIVE_BROWSER_HANDOFF_POLICY"
chmod 600 "$ZULIP_NATIVE_BROWSER_HANDOFF_POLICY"
COMPOSE_FILE+=:rust-backend/staging/native/compose.browser-handoff.yaml

scim_token="$scratch/scim-token"
openssl rand -hex 32 >"$scim_token"
scim_options=(--group-writes --user-name-notifications --user-role-changes --user-email-changes)
scim_options+=('--custom-profile-fields=[["SCIM Department fixture","department"]]')
scim_field=$(schedule_request realm/profile_fields "${schedule_auth[@]}" \
    --data-urlencode 'name=SCIM Department fixture' --data-urlencode field_type=1 | jq -er '.id | numbers')
scim_account=
scim_lifecycle=no
if [ -n "$relay" ]; then
    export ZULIP_NATIVE_ENABLE_SCIM_PROVISIONING=1 ZULIP_NATIVE_ENABLE_SCIM_LIFECYCLE=1
    scim_options+=(--user-creation --user-lifecycle)
    scim_lifecycle=yes
    scim_account=provisioned-by-scim@example.test
fi
export ZULIP_NATIVE_SCIM_READS_POLICY="$scratch/scim-policy.json"
# Generate the policy from the running database before adding the overlay.
(
    unset ZULIP_NATIVE_SCIM_READS_POLICY ZULIP_NATIVE_ENABLE_SCIM_PROVISIONING \
        ZULIP_NATIVE_ENABLE_SCIM_LIFECYCLE ZULIP_NATIVE_ENABLE_SCIM_GROUP_WRITES \
        ZULIP_NATIVE_ENABLE_SCIM_PROFILE_NAMES ZULIP_NATIVE_ENABLE_SCIM_PROFILE_ROLES \
        ZULIP_NATIVE_ENABLE_SCIM_PROFILE_EMAILS ZULIP_NATIVE_ENABLE_SCIM_PROFILE_FIELDS
    native export-scim-reads-policy '' fixture-client false "$scim_token" "${scim_options[@]}"
) >"$ZULIP_NATIVE_SCIM_READS_POLICY"
jq -e --arg origin "$ZULIP_NATIVE_BROWSER_ORIGIN" '
    .origin == $origin and .realm_subdomain == "" and .realm_id > 0
    and .client_name == "fixture-client" and .group_writes and (.authorization_digest | length == 32)
' "$ZULIP_NATIVE_SCIM_READS_POLICY" >/dev/null
export ZULIP_NATIVE_ENABLE_SCIM_GROUP_WRITES=1
export ZULIP_NATIVE_ENABLE_SCIM_PROFILE_NAMES=1 ZULIP_NATIVE_ENABLE_SCIM_PROFILE_ROLES=1
export ZULIP_NATIVE_ENABLE_SCIM_PROFILE_EMAILS=1
export ZULIP_NATIVE_ENABLE_SCIM_PROFILE_FIELDS=1
COMPOSE_FILE+=:rust-backend/staging/native/compose.scim-reads.yaml:rust-backend/staging/native/compose.scim-group-writes.yaml
COMPOSE_FILE+=:rust-backend/staging/native/compose.scim-profile-names.yaml
COMPOSE_FILE+=:rust-backend/staging/native/compose.scim-profile-roles.yaml
COMPOSE_FILE+=:rust-backend/staging/native/compose.scim-profile-emails.yaml
COMPOSE_FILE+=:rust-backend/staging/native/compose.scim-profile-fields.yaml
if [ -n "$scim_account" ]; then
    COMPOSE_FILE+=:rust-backend/staging/native/compose.scim-provisioning.yaml
    COMPOSE_FILE+=:rust-backend/staging/native/compose.scim-lifecycle.yaml
fi
native start
bash rust-backend/tests/check_native_scim_reads.sh \
    "$ZULIP_NATIVE_BROWSER_ORIGIN" "$certificate" "$owner" "$scim_token" "$scim_account" "$scim_lifecycle" yes yes yes yes yes
test "$(query --file=- <<'SQL'
SELECT string_agg(a.event_type::text, ',' ORDER BY a.id)
FROM zulip.zerver_realmauditlog a JOIN zulip.zerver_namedusergroup g ON g.usergroup_ptr_id=a.modified_user_group_id
WHERE g.name='Replaced SCIM Fixture Group';
SQL
)" = 701,703,720,704,720,703
test "$(query --set=email="${scim_account:-$owner}" --file=- <<'SQL'
SELECT EXISTS (
    SELECT FROM zulip.zerver_userprofile u
    JOIN zulip.zerver_realmauditlog a ON a.modified_user_id=u.id AND a.event_type=124
    JOIN zulip.zerver_usermessage receipt ON receipt.user_profile_id=u.id
    JOIN zulip.zerver_message m ON m.id=receipt.message_id AND NOT m.is_channel_message
    JOIN zulip.zerver_userprofile bot ON bot.id=m.sender_id
    WHERE u.delivery_email=:'email' AND bot.delivery_email='notification-bot@zulip.com'
        AND position('Native SCIM Renamed Fixture' in m.content) > 0
);
SQL
)" = t
test "$(query --set=email="$owner" --file=- <<'SQL'
SELECT count(*) = 2 AND array_agg(a.extra_data->>'2' ORDER BY a.id) = ARRAY['200', '100']
FROM zulip.zerver_userprofile u
JOIN zulip.zerver_realmauditlog a ON a.modified_user_id=u.id AND a.event_type=105
WHERE u.delivery_email=:'email';
SELECT EXISTS (
    SELECT FROM zulip.zerver_userprofile u
    JOIN zulip.zerver_usergroupmembership member ON member.user_profile_id=u.id
    JOIN zulip.zerver_namedusergroup g ON g.usergroup_ptr_id=member.user_group_id
    WHERE u.delivery_email=:'email' AND g.realm_id=u.realm_id AND g.name='role:owners' AND g.is_system_group
);
SELECT count(*) = 2
FROM zulip.zerver_userprofile u
JOIN zulip.zerver_usermessage receipt ON receipt.user_profile_id=u.id
JOIN zulip.zerver_message m ON m.id=receipt.message_id AND NOT m.is_channel_message
JOIN zulip.zerver_userprofile bot ON bot.id=m.sender_id
WHERE u.delivery_email=:'email' AND bot.delivery_email='notification-bot@zulip.com'
    AND position('Organization administrator' in m.content) > 0;
SQL
)" = $'t\nt\nt'
test "$(query --set=email="$owner" --file=- <<'SQL'
SELECT count(*) = 2 AND array_agg(a.extra_data->>'2' ORDER BY a.id) = ARRAY['scim-renamed-email@example.test', :'email']
FROM zulip.zerver_userprofile u
JOIN zulip.zerver_realmauditlog a ON a.modified_user_id=u.id AND a.event_type=125
WHERE u.delivery_email=:'email' AND 'scim-renamed-email@example.test' IN (a.extra_data->>'1', a.extra_data->>'2');
SQL
)" = t
test "$(query --set=email="$owner" --set=field="$scim_field" --file=- <<'SQL'
SELECT EXISTS (
    SELECT FROM zulip.zerver_userprofile u
    JOIN zulip.zerver_customprofilefieldvalue profile_value
        ON profile_value.user_profile_id=u.id AND profile_value.field_id=:'field'
    JOIN zulip.zerver_usermessage receipt ON receipt.user_profile_id=u.id
    JOIN zulip.zerver_message m ON m.id=receipt.message_id AND NOT m.is_channel_message
    JOIN zulip.zerver_userprofile bot ON bot.id=m.sender_id
    WHERE u.delivery_email=:'email' AND profile_value.value='Native Engineering Fixture'
        AND bot.delivery_email='notification-bot@zulip.com'
        AND position('Native Engineering Fixture' in m.content) > 0
);
SQL
)" = t
if [ -n "$scim_account" ]; then
    for _ in {1..25}; do
        docker logs "$relay" >"$scratch/scim-mail" 2>&1
        if awk -v account="$scim_account" '
            tolower($1) == "to:" && index($0, account) { found=1 }
            END { exit !found }
        ' "$scratch/scim-mail"; then
            break
        fi
        sleep 1
    done
    awk -v account="$scim_account" '
            tolower($1) == "to:" && index($0, account) { found=1 }
            END { exit !found }
        ' "$scratch/scim-mail"
    test "$(query --set=email="$scim_account" --file=- <<'SQL'
SELECT avatar_source FROM zulip.zerver_userprofile WHERE delivery_email=:'email';
SQL
)" = J
    test "$(query --set=email="$scim_account" --file=- <<'SQL'
SELECT string_agg(a.event_type::text, ',' ORDER BY a.id)
FROM zulip.zerver_realmauditlog a JOIN zulip.zerver_userprofile u ON u.id=a.modified_user_id
WHERE u.delivery_email=:'email' AND a.event_type IN (103,104);
SQL
)" = 103,104
    echo 'Native SCIM created a generated avatar and delivered a registration email through SMTP.'
fi

bash rust-backend/tests/check_native_browser_jwt.sh "$ZULIP_NATIVE_BROWSER_ORIGIN" "$certificate" "$owner" "$jwt_key" yes
query --set=email="$owner" <<'SQL' >/dev/null
UPDATE zulip.zerver_userprofile AS account
SET third_party_api_state = account.third_party_api_state || '{
    "google_meet":{"access_token":"fixture-google"},
    "webex":{"access_token":"fixture-webex"},
    "zoom":{"access_token":"fixture-zoom"},
    "fixture":"preserved"
}'::jsonb
FROM zulip.zerver_realm AS realm
WHERE account.delivery_email=:'email' AND account.realm_id=realm.id AND realm.string_id='';
SQL
video_logout_queue=$(schedule_request register "${schedule_auth[@]}" \
    --data-urlencode 'event_types=["has_google_meet_token","has_webex_token","has_zoom_token"]' \
    --data-urlencode 'fetch_event_types=["video_calls"]' | jq -er '
        select(.has_google_meet_token and .has_webex_token and .has_zoom_token) | .queue_id | strings
    ')
bash rust-backend/tests/check_native_browser_handoff.sh "$ZULIP_NATIVE_BROWSER_ORIGIN" "$certificate" "$owner" ''
test "$(query --set=email="$owner" <<'SQL'
SELECT account.third_party_api_state @> '{"google_meet":null,"webex":null,"zoom":null,"fixture":"preserved"}'::jsonb
FROM zulip.zerver_userprofile AS account
JOIN zulip.zerver_realm AS realm ON realm.id=account.realm_id
WHERE account.delivery_email=:'email' AND realm.string_id='';
SQL
)" = t
video_logout_cursor=-1
for _ in {1..3}; do
    schedule_request events "${schedule_auth[@]}" --get --data-urlencode "queue_id=$video_logout_queue" \
        --data-urlencode "last_event_id=$video_logout_cursor" >"$scratch/video-logout-event-batch"
    cat "$scratch/video-logout-event-batch" >>"$scratch/video-logout-events"
    if jq -es 'map(.events[]) | map(select(.type | startswith("has_"))) | map([.type,.value])
        == [["has_google_meet_token",false],["has_webex_token",false],["has_zoom_token",false]]' \
        "$scratch/video-logout-events" >/dev/null; then
        break
    fi
    video_logout_cursor=$(jq -er '[.events[].id] | max' "$scratch/video-logout-event-batch")
done
jq -es 'map(.events[]) | map(select(.type | startswith("has_"))) | map([.type,.value])
    == [["has_google_meet_token",false],["has_webex_token",false],["has_zoom_token",false]]' \
    "$scratch/video-logout-events" >/dev/null
schedule_request events "${schedule_auth[@]}" --request DELETE --data-urlencode "queue_id=$video_logout_queue" >/dev/null
echo 'Native logout cleared saved call credentials and notified the account.'

export ZULIP_NATIVE_BROWSER_OIDC_POLICY="$scratch/browser-oidc-policy.json"
oidc_fixture="$scratch/oidc-provider"
bash rust-backend/tests/prepare_native_oidc_provider.sh "$oidc_fixture" "$ZULIP_NATIVE_BROWSER_OIDC_POLICY" \
    "$ZULIP_NATIVE_BROWSER_ORIGIN" "$jwt_realm_id"
jq '.enable_external_auth_id_auth=true' "$ZULIP_NATIVE_BROWSER_OIDC_POLICY" >"$scratch/oidc-linked-policy.json"
chmod 600 "$scratch/oidc-linked-policy.json"
export ZULIP_NATIVE_BROWSER_OIDC_POLICY="$scratch/oidc-linked-policy.json"
oidc_candidate="$COMPOSE_PROJECT_NAME-oidc"
docker run --detach --name "$oidc_candidate" --network "${COMPOSE_PROJECT_NAME}_default" \
    --network-alias oidc-provider \
    --mount "type=bind,src=$repository/rust-backend/tests/fixtures/native_oidc_provider.conf,dst=/etc/nginx/conf.d/default.conf,readonly" \
    --mount "type=bind,src=$oidc_fixture,dst=/fixtures,readonly" \
    nginx:1.28-alpine@sha256:a8b39bd9cf0f83869a2162827a0caf6137ddf759d50a171451b335cecc87d236 >/dev/null
oidc_provider=$oidc_candidate
COMPOSE_FILE+=:rust-backend/staging/native/compose.browser-oidc.yaml
native start
oidc_test_mode=linked
if [ "${ZULIP_NATIVE_ENABLE_SIGNUP:-0}" = 1 ]; then
    oidc_test_mode=linked-signup
    oidc_invites_required=$(query -c "SELECT invite_required FROM zulip.zerver_realm WHERE string_id=''")
    query -c "UPDATE zulip.zerver_realm SET invite_required=false WHERE string_id=''" >/dev/null
fi
bash rust-backend/tests/check_native_browser_oidc.sh \
    "$ZULIP_NATIVE_BROWSER_ORIGIN" "$certificate" "$owner" "$oidc_fixture" oidc "$oidc_test_mode"
if [ "$oidc_test_mode" = linked-signup ]; then
    source rust-backend/tests/check_native_external_signup_invitations.sh
    query --set=required="$oidc_invites_required" <<'SQL' >/dev/null
UPDATE zulip.zerver_realm SET invite_required=:'required'::boolean WHERE string_id='';
SQL
fi

saml_fixture="$scratch/saml-provider"
export ZULIP_NATIVE_BROWSER_SAML_POLICY="$saml_fixture/policy.json"
bash rust-backend/tests/prepare_native_saml_fixture.sh "$saml_fixture" "$ZULIP_NATIVE_BROWSER_ORIGIN" "$jwt_realm_id"
COMPOSE_FILE+=:rust-backend/staging/native/compose.browser-saml.yaml
query --set=realm="$jwt_realm_id" <<'SQL'
INSERT INTO zulip.zerver_realmauthenticationmethod (realm_id,name)
VALUES (:realm,'SAML') ON CONFLICT DO NOTHING;
SQL
native start
saml_test_mode=login
if [ "${ZULIP_NATIVE_ENABLE_SIGNUP:-0}" = 1 ]; then
    saml_test_mode=signup
    saml_invites_required=$(query -c "SELECT invite_required FROM zulip.zerver_realm WHERE string_id=''")
    query -c "UPDATE zulip.zerver_realm SET invite_required=false WHERE string_id=''" >/dev/null
fi
bash rust-backend/tests/check_native_browser_saml.sh \
    "$ZULIP_NATIVE_BROWSER_ORIGIN" "$certificate" "$owner" "$saml_fixture" \
    "$binaries/examples/native-saml-fixture" "$saml_test_mode"
if [ "$saml_test_mode" = signup ]; then
    query --set=required="$saml_invites_required" <<'SQL'
UPDATE zulip.zerver_realm SET invite_required=:'required'::boolean WHERE string_id='';
SQL
fi
test "$(query --set=owner="$owner" <<'SQL'
SELECT count(*) FROM zulip.zerver_externalauthid identity
JOIN zulip.zerver_userprofile u ON u.id=identity.user_id AND u.realm_id=identity.realm_id
WHERE u.delivery_email=:'owner' AND identity.external_auth_method_name='saml:fixture'
  AND identity.external_auth_id='fixture:native-saml-subject';
SQL
)" = 1

export ZULIP_NATIVE_PUSH_TEST_POLICY="$scratch/push-test-policy.json"
jq -cn --arg origin "$ZULIP_NATIVE_BROWSER_ORIGIN" --argjson realm "$jwt_realm_id" '{
    services_url: "http://127.0.0.1:19095",
    organization_id: "native-push-fixture",
    organization_key: "fixture-key",
    server_version: "native-fixture",
    external_host: ($origin | sub("^https://"; "")),
    realm_urls: {($realm | tostring): $origin},
    proxy: null
}' >"$ZULIP_NATIVE_PUSH_TEST_POLICY"
chmod 600 "$ZULIP_NATIVE_PUSH_TEST_POLICY"
COMPOSE_FILE+=:rust-backend/staging/native/compose.push-test.yaml
native start
push_candidate="$COMPOSE_PROJECT_NAME-push-test"
gateway=$(docker compose ps -q gateway)
docker run --detach --name "$push_candidate" --network "container:$gateway" \
    --mount "type=bind,src=$repository/rust-backend/tests/fixtures/native_push_bouncer.conf,dst=/etc/nginx/conf.d/default.conf,readonly" \
    nginx:1.28-alpine@sha256:a8b39bd9cf0f83869a2162827a0caf6137ddf759d50a171451b335cecc87d236 >/dev/null
push_test_provider=$push_candidate
docker exec "$push_test_provider" sh -ec '
    for attempt in $(seq 1 30); do
        if test -s /var/run/nginx.pid; then exit 0; fi
        sleep 1
    done
    exit 1
'
query --set=owner="$owner" <<'SQL' >/dev/null
WITH targets AS (
    SELECT id, 'native-push-fixture-owner' AS token FROM zulip.zerver_userprofile WHERE delivery_email = :'owner'
    UNION ALL SELECT id, 'native-push-fixture-other'
    FROM (SELECT id FROM zulip.zerver_userprofile WHERE is_bot ORDER BY id LIMIT 1) AS bot
)
INSERT INTO zulip.zerver_pushdevicetoken (user_id, token, kind, last_updated)
SELECT id, token, 1, now() FROM targets;
SQL
e2ee_foreign_device=$(query --set=owner="$owner" <<'SQL'
WITH accounts AS (
    SELECT id, realm_id, is_bot FROM zulip.zerver_userprofile WHERE delivery_email = :'owner'
    UNION ALL SELECT id, realm_id, is_bot FROM (
        SELECT id, realm_id, is_bot FROM zulip.zerver_userprofile WHERE is_bot ORDER BY id LIMIT 1
    ) AS other
), fixture AS (
    INSERT INTO zulip.zerver_device (user_id, push_key, push_key_id, push_token_id, push_token_kind)
    SELECT accounts.id, convert_to('1' || repeat('K', 32), 'UTF8'), 767676, device.token, device.kind
    FROM accounts CROSS JOIN (VALUES (42, 'fcm', false), (43, 'apns', false), (94, 'fcm', true)) AS device(token, kind, bot)
    WHERE accounts.is_bot = device.bot
    RETURNING id, push_token_id
), state AS (
    UPDATE zulip.zerver_realm AS realm
    SET push_notifications_enabled = false, push_notifications_enabled_end_timestamp = NULL
    FROM accounts WHERE realm.id = accounts.realm_id AND NOT accounts.is_bot
)
SELECT id FROM fixture WHERE push_token_id = 94;
SQL
)
[[ "$e2ee_foreign_device" =~ ^[0-9]+$ ]]
ZULIP_NATIVE_TEST_FOREIGN_E2EE_DEVICE="$e2ee_foreign_device" bash rust-backend/tests/check_native_push_test.sh "${test_arguments[@]}"
test "$(docker logs "$push_test_provider" 2>&1 | grep -Fc 'POST /api/v1/remotes/push/test_notification')" = 2
test "$(docker logs "$push_test_provider" 2>&1 | grep -Fc 'POST /api/v1/remotes/push/e2ee/notify')" = 1
test "$(query --set=owner="$owner" --set=foreign="$e2ee_foreign_device" <<'SQL'
SELECT EXISTS (
    SELECT FROM zulip.zerver_device AS device
    JOIN zulip.zerver_userprofile AS account ON account.id = device.user_id
    WHERE device.push_key_id = 767676 AND device.push_token_id IS NULL AND account.delivery_email = :'owner'
) AND EXISTS (
    SELECT FROM zulip.zerver_device WHERE push_key_id = 767676 AND id = :foreign AND push_token_id = 94
) AND EXISTS (
    SELECT FROM zulip.analytics_realmcount AS counts JOIN zulip.zerver_realm AS realm ON realm.id = counts.realm_id
    WHERE realm.string_id = '' AND realm.push_notifications_enabled
        AND extract(epoch FROM realm.push_notifications_enabled_end_timestamp) = 2147000000
        AND counts.property = 'mobile_pushes_sent::day' AND counts.value = 1
);
SQL
)" = t
test "$(docker compose exec -T auth-redis sh -ec '
    export REDISCLI_AUTH=$(cat /run/secrets/password_redis_password)
    redis-cli --raw EXISTS push_notifications_recently_working_ts
')" = 1

gateway=$(docker compose ps -q gateway)
summary_guest=$(query <rust-backend/tests/seed_native_summary_guest.sql)
summary_guest_auth="$scratch/summary-guest-auth"
jq -er '"user = \"" + .email + ":" + .api_key + "\""' <<<"$summary_guest" >"$summary_guest_auth"
rustc --edition=2024 rust-backend/tests/fixtures/native_guest_summary_provider.rs -o "$scratch/guest-summary-provider"
summary_candidate="$COMPOSE_PROJECT_NAME-summary-guest"
docker run --detach --name "$summary_candidate" --network "container:$gateway" \
    --mount "type=bind,src=$scratch/guest-summary-provider,dst=/opt/guest-summary-provider,readonly" \
    --entrypoint /opt/guest-summary-provider \
    debian:trixie-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979 >/dev/null
summary_provider=$summary_candidate
curl --fail --silent --show-error --max-time 35 --noproxy '*' --retry 4 --retry-delay 1 \
    --cacert "$certificate" --resolve "example.test:$ZULIP_NATIVE_HTTPS_PORT:127.0.0.1" \
    --config "$summary_guest_auth" --get \
    --data-urlencode 'narrow=[["channel","general"],["topic","Native summary guest fixture"]]' \
    "$ZULIP_NATIVE_BROWSER_ORIGIN/api/v1/messages/summary" | jq -e '
        .result == "success" and (.summary | contains("Guest summary <strong>verified</strong>"))
    ' >/dev/null
rm "$summary_guest_auth"
bash rust-backend/tests/check_native_messaging_events.sh \
    "$ZULIP_NATIVE_BROWSER_ORIGIN" "$certificate" "$owner" "$password" restricted_subscription
printf '%s\n' "$summary_guest" >"$scratch/summary-guest-profile"
bash rust-backend/tests/check_native_messaging_events.sh \
    "$ZULIP_NATIVE_BROWSER_ORIGIN" "$certificate" "$owner" "$password" guest_subscription_visibility "$scratch/summary-guest-profile"
rm "$scratch/summary-guest-profile"
query --set=guest="$(jq -er '.guest | numbers' <<<"$summary_guest")" \
    --set=visibility_group="$(jq -er '.visibility_group | numbers' <<<"$summary_guest")" <<'SQL' >/dev/null
UPDATE zulip.zerver_realm AS realm SET can_access_all_users_group_id = :visibility_group
FROM zulip.zerver_userprofile AS guest WHERE guest.id=:guest AND guest.realm_id=realm.id;
SQL
docker rm -f "$summary_provider" >/dev/null
summary_provider=
printf 'Native guest summaries redact inaccessible sender names before calling the provider.\n'
query <rust-backend/tests/seed_native_bot_key_rotation.sql >"$scratch/bot-rotation-fixtures"
source rust-backend/tests/check_native_generic_bot_direct.sh
source rust-backend/tests/check_native_generic_bot_channel.sh
bash rust-backend/tests/check_native_bot_key_rotation.sh "${test_arguments[@]}" "$scratch/bot-rotation-fixtures"

source rust-backend/tests/check_native_soft_deactivation.sh
source rust-backend/tests/check_native_generic_bot_creation.sh
source rust-backend/tests/check_native_full_members.sh
test "$(query <<'SQL'
SELECT NOT EXISTS (SELECT FROM zulip.zerver_pushdevicetoken WHERE token = 'rotation-bot')
    AND EXISTS (SELECT FROM zulip.zerver_pushdevicetoken WHERE token = 'rotation-member')
    AND NOT EXISTS (
        SELECT FROM zulip.zerver_device AS device
        JOIN zulip.zerver_userprofile AS bot ON bot.id = device.user_id
        WHERE bot.email = 'rotation-bot@example.test' AND device.push_key_id = 727272
    ) AND EXISTS (
        SELECT FROM zulip.zerver_device AS device
        JOIN zulip.zerver_userprofile AS member ON member.id = device.user_id
        WHERE member.email = 'rotation-member@example.test' AND device.push_key_id = 727272
    ) AND 2 = (
        SELECT count(*) FROM zulip.zerver_realmauditlog AS audit
        JOIN zulip.zerver_userprofile AS bot ON bot.id = audit.modified_user_id
        WHERE bot.email = 'rotation-bot@example.test' AND audit.acting_user_id = bot.bot_owner_id
            AND audit.event_type = 127
    );
SQL
)" = t

query <rust-backend/tests/seed_native_github_accounts.sql | grep -Eq '^[0-9]+$'
export ZULIP_NATIVE_BROWSER_GITHUB_POLICY="$scratch/browser-github-policy.json"
github_fixture="$scratch/github-provider"
bash rust-backend/tests/prepare_native_github_provider.sh "$github_fixture" "$ZULIP_NATIVE_BROWSER_GITHUB_POLICY" \
    "$ZULIP_NATIVE_BROWSER_ORIGIN" "$jwt_realm_id"
github_candidate="$COMPOSE_PROJECT_NAME-github"
docker run --detach --name "$github_candidate" --network "${COMPOSE_PROJECT_NAME}_default" \
    --network-alias github-provider \
    --mount "type=bind,src=$repository/rust-backend/tests/fixtures/native_github_provider.conf,dst=/etc/nginx/conf.d/default.conf,readonly" \
    --mount "type=bind,src=$github_fixture,dst=/fixtures,readonly" \
    nginx:1.28-alpine@sha256:a8b39bd9cf0f83869a2162827a0caf6137ddf759d50a171451b335cecc87d236 >/dev/null
github_provider=$github_candidate
COMPOSE_FILE+=:rust-backend/staging/native/compose.browser-github.yaml
native start
bash rust-backend/tests/check_native_browser_github.sh "$ZULIP_NATIVE_BROWSER_ORIGIN" "$certificate"
test "$(query -c "SELECT last_login IS NOT NULL FROM zulip.zerver_userprofile WHERE email = 'github-alternate@example.test'")" = t
export ZULIP_NATIVE_BROWSER_GITLAB_POLICY="$scratch/browser-gitlab-policy.json"
gitlab_fixture="$scratch/gitlab-provider"
bash rust-backend/tests/prepare_native_gitlab_provider.sh "$gitlab_fixture" "$ZULIP_NATIVE_BROWSER_GITLAB_POLICY" \
    "$ZULIP_NATIVE_BROWSER_ORIGIN" "$jwt_realm_id"
gitlab_candidate="$COMPOSE_PROJECT_NAME-gitlab"
docker run --detach --name "$gitlab_candidate" --network "${COMPOSE_PROJECT_NAME}_default" \
    --network-alias gitlab-provider \
    --mount "type=bind,src=$repository/rust-backend/tests/fixtures/native_gitlab_provider.conf,dst=/etc/nginx/conf.d/default.conf,readonly" \
    --mount "type=bind,src=$gitlab_fixture,dst=/fixtures,readonly" \
    nginx:1.28-alpine@sha256:a8b39bd9cf0f83869a2162827a0caf6137ddf759d50a171451b335cecc87d236 >/dev/null
gitlab_provider=$gitlab_candidate
COMPOSE_FILE+=:rust-backend/staging/native/compose.browser-gitlab.yaml
native start
query --set=owner="$owner" --set=realm="$jwt_realm_id" <<'SQL'
INSERT INTO zulip.zerver_realmauthenticationmethod (realm_id, name) VALUES (:realm, 'GitLab') ON CONFLICT DO NOTHING;
INSERT INTO zulip.zerver_alertword (user_profile_id, realm_id, word)
SELECT id, realm_id, 'gitlab-primary-fixture' FROM zulip.zerver_userprofile
WHERE realm_id=:realm AND delivery_email=:'owner';
SQL
bash rust-backend/tests/check_native_browser_gitlab.sh "$ZULIP_NATIVE_BROWSER_ORIGIN" "$certificate"
query --set=owner="$owner" --set=realm="$jwt_realm_id" <<'SQL'
DELETE FROM zulip.zerver_alertword AS alert USING zulip.zerver_userprofile AS account
WHERE alert.user_profile_id=account.id AND alert.realm_id=:realm
  AND account.realm_id=:realm AND account.delivery_email=:'owner' AND alert.word='gitlab-primary-fixture';
SQL
if [ "${ZULIP_NATIVE_ENABLE_SIGNUP:-0}" = 1 ]; then
    code_host_invites_required=$(query -c "SELECT invite_required FROM zulip.zerver_realm WHERE string_id=''")
    query --set=realm="$jwt_realm_id" <<'SQL'
UPDATE zulip.zerver_realm SET invite_required=false WHERE id=:realm;
SQL
    bash rust-backend/tests/check_native_code_host_signup.sh \
        "$ZULIP_NATIVE_BROWSER_ORIGIN" "$certificate" "$github_fixture" "$gitlab_fixture"
    query --set=required="$code_host_invites_required" --set=realm="$jwt_realm_id" <<'SQL'
UPDATE zulip.zerver_realm SET invite_required=:'required'::boolean WHERE id=:realm;
SQL
fi
export ZULIP_NATIVE_BROWSER_GOOGLE_POLICY="$scratch/browser-google-policy.json"
jq 'del(.idp, .enable_external_auth_id_auth)' "$ZULIP_NATIVE_BROWSER_OIDC_POLICY" >"$ZULIP_NATIVE_BROWSER_GOOGLE_POLICY"
COMPOSE_FILE+=:rust-backend/staging/native/compose.browser-google.yaml
native start
query --set=realm="$jwt_realm_id" <<'SQL'
DELETE FROM zulip.zerver_realmauthenticationmethod WHERE realm_id = :realm AND name = 'Google';
SQL
test "$(native_test_request "$scratch/google-disabled-headers" "$scratch/google-disabled-response" \
    --silent --show-error --max-time 30 --noproxy '*' --cacert "$certificate" \
    --resolve "$ZULIP_NATIVE_HOST:$ZULIP_NATIVE_HTTPS_PORT:127.0.0.1" \
    "$ZULIP_NATIVE_BROWSER_ORIGIN/accounts/login/social/google")" = 403
test "$(native_test_request "$scratch/google-disabled-signup-headers" "$scratch/google-disabled-signup-response" \
    --silent --show-error --max-time 30 --noproxy '*' --cacert "$certificate" \
    --resolve "$ZULIP_NATIVE_HOST:$ZULIP_NATIVE_HTTPS_PORT:127.0.0.1" \
    "$ZULIP_NATIVE_BROWSER_ORIGIN/accounts/register/social/google")" = 403
query --set=realm="$jwt_realm_id" <<'SQL'
INSERT INTO zulip.zerver_realmauthenticationmethod (realm_id, name) VALUES (:realm, 'Google');
SQL
query --set=realm="$jwt_realm_id" <<'SQL'
UPDATE zulip.zerver_realm SET invite_required=false WHERE id=:realm;
SQL
bash rust-backend/tests/check_native_browser_oidc.sh \
    "$ZULIP_NATIVE_BROWSER_ORIGIN" "$certificate" "$owner" "$oidc_fixture" google google-signup
query --set=realm="$jwt_realm_id" <<'SQL'
UPDATE zulip.zerver_realm SET invite_required=true WHERE id=:realm;
SQL
export ZULIP_NATIVE_ENABLE_WEB_PUBLIC_STREAMS=1
COMPOSE_FILE+=:rust-backend/staging/native/compose.web-public-messages.yaml
native start
source rust-backend/tests/check_native_public_messages.sh
echo 'Native installation, upgrade, restart, browser authentication, messaging, scheduled delivery, reminders, search, site backup and recovery, and password reset passed without Python.'

# Exercise the proxy and standalone outgoing webhook worker with the other services still active.
rustc --edition=2024 rust-backend/tests/fixtures/native_webhook_proxy.rs -o "$scratch/webhook-proxy"
webhook_candidate="$COMPOSE_PROJECT_NAME-webhook-proxy"
docker run --detach --name "$webhook_candidate" --network "${COMPOSE_PROJECT_NAME}_default" \
    --network-alias webhook-proxy \
    --mount "type=bind,src=$scratch/webhook-proxy,dst=/webhook-proxy,readonly" \
    debian:trixie-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979 \
    /webhook-proxy >/dev/null
webhook_proxy=$webhook_candidate
export ZULIP_NATIVE_OUTGOING_WEBHOOK_PROXY=http://webhook-proxy:19092
COMPOSE_FILE+=:rust-backend/staging/native/compose.outgoing-webhooks.yaml
native start
webhook_fixture_log() {
    docker logs "$webhook_proxy"
}
source rust-backend/tests/check_native_outgoing_webhooks.sh
source rust-backend/tests/check_native_channel_webhooks.sh
export ZULIP_NATIVE_ENABLE_EMBEDDED_BOTS=1
COMPOSE_FILE+=:rust-backend/staging/native/compose.embedded-bots.yaml
native start
source rust-backend/tests/check_native_embedded_bots.sh
source rust-backend/tests/check_native_embedded_bot_creation.sh
source rust-backend/tests/check_native_followup_bot.sh
source rust-backend/tests/check_native_virtual_fs.sh
bash rust-backend/tests/check_native_messaging_events.sh \
    "$ZULIP_NATIVE_BROWSER_ORIGIN" "$certificate" "$owner" "$password" widgets

# Verify the existing-account directory sign-in with a disposable LDAPS server.
ldap_fixture="$scratch/ldap-fixture"
bash rust-backend/tests/prepare_native_ldap_fixture.sh "$ldap_fixture" ldaps://directory-fixture:636
ldap_image="$COMPOSE_PROJECT_NAME-ldap"
docker build --tag "$ldap_image" --file rust-backend/tests/fixtures/Dockerfile.ldap rust-backend/tests/fixtures
ldap_candidate="$COMPOSE_PROJECT_NAME-ldap"
docker run --detach --name "$ldap_candidate" --network "${COMPOSE_PROJECT_NAME}_default" \
    --network-alias directory-fixture --mount "type=bind,src=$ldap_fixture,dst=/fixture" "$ldap_image" \
    sh -ec 'slapadd -f /fixture/slapd.conf -l /fixture/directory.ldif &&
            exec slapd -d 0 -f /fixture/slapd.conf -h "ldaps://0.0.0.0:636/"' >/dev/null
ldap_server=$ldap_candidate
for _ in {1..30}; do
    if docker exec "$ldap_server" test -s /run/ldap-fixture.pid; then break; fi
    sleep 1
done
docker exec "$ldap_server" test -s /run/ldap-fixture.pid
export ZULIP_NATIVE_BROWSER_LDAP_POLICY="$ldap_fixture/policy.json"
COMPOSE_FILE+=:rust-backend/staging/native/compose.browser-ldap.yaml
native start
if [ -n "${relay:-}" ] && [ -n "${mail_checks:-}" ]; then
    ldap_fixture_mail() {
        docker logs "$relay"
    }
fi
source rust-backend/tests/check_native_ldap_login.sh "$ldap_fixture/person-password" "$ldap_fixture/wrong-password"

query <<'SQL'
UPDATE zulip.zerver_userprofile SET full_name='Old directory fixture name'
WHERE delivery_email='ldap-fixture@example.test' AND is_active;
SQL
native sync-ldap-names | grep -Fxq 'Synchronized 1 directory profile names.'
test "$(query -c "SELECT full_name FROM zulip.zerver_userprofile
                 WHERE delivery_email='ldap-fixture@example.test' AND is_active")" = 'LDAP Fixture'
test "$(query -c "SELECT count(*) FROM zulip.zerver_realmauditlog audit JOIN zulip.zerver_userprofile account
                   ON audit.modified_user_id=account.id WHERE account.delivery_email='ldap-fixture@example.test'
                   AND audit.acting_user_id IS NULL AND audit.event_type=124")" = 1
native sync-ldap-names | grep -Fxq 'Synchronized 0 directory profile names.'

(
    avatar_policy="$ldap_fixture/avatar-policy.json"
    jq '.avatar_attribute="jpegPhoto"' "$ZULIP_NATIVE_BROWSER_LDAP_POLICY" >"$avatar_policy"
    export ZULIP_NATIVE_BROWSER_LDAP_POLICY="$avatar_policy"
    ldap_avatar_salt_path="$ZULIP_NATIVE_FILES/message-profile/avatar-salt"
    ldap_avatar_sync() { native sync-ldap-avatars; }
    ldap_avatar_file() {
        docker compose exec -T listener cat "/opt/zulip/native-uploads/user_avatars/$1"
    }
    source rust-backend/tests/check_native_ldap_avatars.sh
)

ldap_full_name_policy="$ZULIP_NATIVE_BROWSER_LDAP_POLICY"
jq 'del(.full_name_attribute) | .name_attributes={first:"givenName",last:"sn"}' \
    "$ldap_full_name_policy" >"$ldap_fixture/split-name-policy.json"
export ZULIP_NATIVE_BROWSER_LDAP_POLICY="$ldap_fixture/split-name-policy.json"
query <<'SQL'
UPDATE zulip.zerver_userprofile SET full_name='Old split directory fixture name'
WHERE delivery_email='ldap-fixture@example.test' AND is_active;
SQL
native sync-ldap-names | grep -Fxq 'Synchronized 1 directory profile names.'
test "$(query -c "SELECT full_name FROM zulip.zerver_userprofile
                 WHERE delivery_email='ldap-fixture@example.test' AND is_active")" = 'LDAP Fixture'
export ZULIP_NATIVE_BROWSER_LDAP_POLICY="$ldap_full_name_policy"

query <<'SQL'
INSERT INTO zulip.zerver_customprofilefield
    (realm_id,name,hint,field_type,field_data,"order",required,editable_by_user,display_in_profile_summary,use_for_user_matching)
SELECT realm.id,'LDAP Department','',1,'{}',
       (SELECT coalesce(max("order"),0)+1 FROM zulip.zerver_customprofilefield field WHERE field.realm_id=realm.id),
       false,false,false,false
FROM zulip.zerver_realm realm WHERE realm.string_id='';
SQL
native sync-ldap-profile-fields | grep -Fxq 'Synchronized custom fields for 1 directory profiles.'
test "$(query <<'SQL'
SELECT value.value || ':' || value.rendered_value FROM zulip.zerver_customprofilefieldvalue value
JOIN zulip.zerver_customprofilefield field ON field.id=value.field_id
JOIN zulip.zerver_userprofile account ON account.id=value.user_profile_id AND account.realm_id=field.realm_id
WHERE field.name='LDAP Department' AND account.delivery_email='ldap-fixture@example.test';
SQL
)" = 'Systems Operations:<p>Systems Operations</p>'
test "$(query <<'SQL'
SELECT count(*) FROM zulip.zerver_message message
JOIN zulip.zerver_userprofile sender ON sender.id=message.sender_id
JOIN zulip.zerver_usermessage receipt ON receipt.message_id=message.id
JOIN zulip.zerver_userprofile account ON account.id=receipt.user_profile_id AND account.realm_id=message.realm_id
WHERE sender.delivery_email='notification-bot@zulip.com' AND account.delivery_email='ldap-fixture@example.test'
  AND NOT message.is_channel_message AND message.content LIKE '%New LDAP Department:% Systems Operations%';
SQL
)" = 1
native sync-ldap-profile-fields | grep -Fxq 'Synchronized custom fields for 0 directory profiles.'
source rust-backend/tests/check_native_ldap_lifecycle.sh
source rust-backend/tests/check_native_ldap_groups.sh

export ZULIP_NATIVE_CHANNEL_EMAIL_GATEWAY='{"pattern":"%s@inbox.example.test","gateway":"emailgateway@zulip.com"}'
COMPOSE_FILE+=:rust-backend/staging/native/compose.channel-email.yaml
COMPOSE_FILE+=:rust-backend/staging/native/compose.channel-email-attachments.yaml
native start
(
    installation_scratch=$scratch
    receive_channel_email() {
        local scratch=$installation_scratch
        native receive-channel-email
    }
    source rust-backend/tests/check_native_channel_email.sh \
        "$ZULIP_NATIVE_BROWSER_ORIGIN" "$certificate" "$owner" "$password" --attachments receive_channel_email
)
test "$(query -c "SELECT count(*) FROM zulip.zerver_attachment_messages link
    JOIN zulip.zerver_message message ON message.id=link.message_id
    WHERE message.subject='Channel email attachments' AND message.has_attachment")" = 2

export ZULIP_NATIVE_CHANNEL_SMTP_POLICY="$scratch/channel-smtp.json"
export ZULIP_NATIVE_CHANNEL_SMTP_PORT="${ZULIP_NATIVE_TEST_SMTP_PORT:-19625}"
openssl req -x509 -nodes -newkey rsa:2048 -days 1 -subj '/CN=example.test' \
    -addext 'subjectAltName=DNS:example.test' -keyout "$scratch/smtp-listener-key.pem" \
    -out "$scratch/smtp-listener-cert.pem" >/dev/null 2>&1
jq -n --rawfile cert "$scratch/smtp-listener-cert.pem" --rawfile key "$scratch/smtp-listener-key.pem" '{
    listen:"0.0.0.0:8025", server_name:"example.test",
    tls:{certificate_pem:$cert,private_key_pem:$key}
}' >"$ZULIP_NATIVE_CHANNEL_SMTP_POLICY"
native start
source rust-backend/tests/check_native_channel_smtp.sh

imap_address=$(query <<'SQL'
SELECT 'general.' || a.email_token || '.show-sender@inbox.example.test'
FROM zulip.zerver_channelemailaddress a
JOIN zulip.zerver_stream s ON s.id=a.channel_id AND s.realm_id=a.realm_id
JOIN zulip.zerver_userprofile sender ON sender.id=a.sender_id
JOIN zulip.zerver_realm r ON r.id=a.realm_id
WHERE r.string_id='' AND s.name='general' AND sender.delivery_email='emailgateway@zulip.com' AND NOT a.deactivated
ORDER BY a.id LIMIT 1;
SQL
)
test -n "$imap_address"
imap_fixture="$scratch/channel-imap"
bash rust-backend/tests/prepare_native_channel_imap_fixture.sh "$imap_fixture" imap-fixture 19963 "$imap_address"
export ZULIP_NATIVE_CHANNEL_IMAP_POLICY="$imap_fixture/policy.json"
imap_candidate="$COMPOSE_PROJECT_NAME-imap"
imap_image=$(docker compose images -q listener)
test -n "$imap_image"
docker run --detach --name "$imap_candidate" --network "${COMPOSE_PROJECT_NAME}_default" \
    --network-alias imap-fixture \
    --mount "type=bind,src=$imap_fixture,dst=/fixture,readonly" \
    --mount "type=bind,src=$binaries/examples/native-imap-fixture,dst=/imap-fixture,readonly" \
    --entrypoint /imap-fixture \
    "$imap_image" 0.0.0.0:19963 /fixture >/dev/null
imap_server=$imap_candidate
source rust-backend/tests/check_native_channel_imap.sh
test "$(docker logs "$imap_server" 2>&1 | grep -Fc 'Expunged fixture UID ')" = 2

# Exercise the website worker through the same HTTP proxy role as production.
rustc --edition=2024 rust-backend/tests/fixtures/native_website_proxy.rs -o "$scratch/website-proxy"
website_proxy="$COMPOSE_PROJECT_NAME-website-proxy"
gateway=$(docker compose ps -q gateway)
docker run --detach --name "$website_proxy" --network "container:$gateway" \
    --mount "type=bind,src=$scratch/website-proxy,dst=/opt/website-proxy,readonly" \
    --entrypoint /opt/website-proxy \
    debian:trixie-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979 >/dev/null
export ZULIP_NATIVE_WEBSITE_PREVIEW_PROXY=http://127.0.0.1:19094
export ZULIP_NATIVE_WEBSITE_MEDIA_POLICY="$scratch/website-media-policy.json"
cat >"$ZULIP_NATIVE_WEBSITE_MEDIA_POLICY" <<'JSON'
{
    "static_url": "/static/",
    "external_uri_scheme": "https://",
    "camo_uri": "https://camo.example.test/",
    "camo_key": "test-key-for-website-previews"
}
JSON
COMPOSE_FILE+=:rust-backend/staging/native/compose.website-previews.yaml
native start
website_proxy_log() {
    docker logs "$website_proxy"
}
source rust-backend/tests/check_native_website_previews.sh
