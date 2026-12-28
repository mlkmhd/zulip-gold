# Sourced by the native Compose fixture after the messaging tests.
(
    set -Eeuo pipefail
    trap 'printf "Native public messages check failed at line %s\n" "$LINENO" >&2' ERR

    fixture=$(query --set=owner="$owner" <<'SQL'
BEGIN;
SET LOCAL search_path = pg_catalog, zulip;
INSERT INTO zulip.zerver_client (name) VALUES ('website') ON CONFLICT (name) DO NOTHING;
WITH owner AS MATERIALIZED (
    SELECT account.id, account.realm_id
    FROM zulip.zerver_userprofile AS account
    JOIN zulip.zerver_realm AS realm ON realm.id = account.realm_id
    WHERE realm.string_id = '' AND account.delivery_email = :'owner'
), spectator AS (
    UPDATE zulip.zerver_realm AS realm SET enable_spectator_access = true
    FROM owner WHERE realm.id = owner.realm_id
), public_channel AS (
    UPDATE zulip.zerver_stream AS s SET is_web_public = true, invite_only = false,
        history_public_to_subscribers = true
    FROM owner WHERE s.realm_id = owner.realm_id AND s.name = 'general'
    RETURNING s.id, s.recipient_id
), private_channel AS (
    UPDATE zulip.zerver_stream AS s SET is_web_public = false, invite_only = true,
        history_public_to_subscribers = false
    FROM owner WHERE s.realm_id = owner.realm_id AND s.name = 'sandbox'
    RETURNING s.id, s.recipient_id
), dm_group AS (
    INSERT INTO zulip.zerver_huddle (huddle_hash, group_size)
    VALUES (replace(gen_random_uuid()::text, '-', ''), 1) RETURNING id
), dm_recipient AS (
    INSERT INTO zulip.zerver_recipient (type, type_id)
    SELECT 3, id FROM dm_group RETURNING id
), recipients AS (
    SELECT 'Web-public message' AS label, recipient_id, true AS is_channel FROM public_channel
    UNION ALL SELECT 'Private channel message', recipient_id, true FROM private_channel
    UNION ALL SELECT 'Direct message', id, false FROM dm_recipient
), messages AS (
    INSERT INTO zulip.zerver_message (
        subject, content, rendered_content, rendered_content_version, date_sent, has_attachment,
        has_image, has_link, sender_id, sending_client_id, realm_id, recipient_id, is_channel_message
    )
    SELECT 'Native spectator fixture', recipients.label, '<p>' || recipients.label || '</p>',
        1, now(), false, false, false, owner.id, client.id, owner.realm_id,
        recipients.recipient_id, recipients.is_channel
    FROM owner CROSS JOIN recipients CROSS JOIN zulip.zerver_client AS client
    WHERE client.name = 'website'
    RETURNING id, content
)
SELECT json_build_object(
    'public', (SELECT id FROM public_channel),
    'private', (SELECT id FROM private_channel),
    'messages', (SELECT json_object_agg(content, id) FROM messages)
);
COMMIT;
SQL
    )
    message=$(jq -er '.messages["Web-public message"] | numbers' <<<"$fixture")
    private_channel=$(jq -er '.private | numbers' <<<"$fixture")
    public_channel=$(jq -er '.public | numbers' <<<"$fixture")
    ids=$(jq -cer '.messages | [.[]] | select(length == 3)' <<<"$fixture")
    query_string='[["channels","web-public"],["topic","Native spectator fixture"]]'

    public_request() {
        local expected=$1 endpoint=$2 status
        shift 2
        status=$(native_test_request "$scratch/public-messages-headers" "$scratch/public-messages-body" \
            --silent --show-error --max-time 35 --noproxy '*' --cacert "$certificate" \
            --resolve "$ZULIP_NATIVE_HOST:$ZULIP_NATIVE_HTTPS_PORT:127.0.0.1" \
            --get "$@" "$ZULIP_NATIVE_BROWSER_ORIGIN$endpoint")
        if [ "$status" != "$expected" ]; then
            printf 'Expected HTTP %s, received %s for %s\n' "$expected" "$status" "$endpoint" >&2
            return 1
        fi
    }
    for endpoint in /api/v1/messages /json/messages; do
        public_request 200 "$endpoint" --data-urlencode "narrow=$query_string" \
            --data-urlencode 'anchor=oldest' --data-urlencode 'num_after=5'
        jq -e --argjson message "$message" --argjson channel "$public_channel" '
            .result == "success" and .anchor == 0 and .found_oldest and .found_newest
            and (.messages | length) == 1
            and .messages[0].id == $message and .messages[0].stream_id == $channel
            and .messages[0].flags == ["read"] and .messages[0].content == "<p>Web-public message</p>"
        ' "$scratch/public-messages-body" >/dev/null
        public_request 200 "$endpoint" --data-urlencode 'narrow=[["streams","web-public"]]' \
            --data-urlencode "message_ids=$ids" --data-urlencode 'apply_markdown=false'
        jq -e --argjson message "$message" '
            [.messages[].id] == [$message] and .messages[0].content == "Web-public message"
        ' "$scratch/public-messages-body" >/dev/null
    done
    public_request 401 /api/v1/messages --data-urlencode 'anchor=newest'
    public_request 400 /api/v1/messages --data-urlencode 'anchor=newest' \
        --data-urlencode "narrow=[{\"operator\":\"channels\",\"operand\":\"web-public\"},{\"operator\":\"channel\",\"operand\":$private_channel}]"
    public_request 401 /api/v1/messages --header 'Authorization: Basic aW52YWxpZDppbnZhbGlk' \
        --data-urlencode 'anchor=newest' --data-urlencode "narrow=$query_string"

    query -c "UPDATE zulip.zerver_realm SET enable_spectator_access = false WHERE string_id = ''" >/dev/null
    public_request 401 /api/v1/messages --data-urlencode 'anchor=newest' --data-urlencode "narrow=$query_string"
    printf 'Native web-public history served both aliases and excluded private channels and direct messages.\n'
)
