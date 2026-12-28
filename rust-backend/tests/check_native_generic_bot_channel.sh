# Sourced before rotating the ordinary bot's key.
(
    set -Eeuo pipefail
    fixture="$scratch/bot-rotation-fixtures"
    bot=$(jq -er '."rotation-bot".id | numbers' "$fixture")
    member=$(jq -er '."rotation-member".id | numbers' "$fixture")
    for account in rotation-bot rotation-member; do
        jq -er --arg name "$account" '.[$name] | "user = \"" + .email + ":" + .key + "\""' \
            "$fixture" >"$scratch/$account-channel-auth"
    done
    channel_ids=$(query --set=bot="$bot" --set=member="$member" <<'SQL'
BEGIN;
SET LOCAL search_path = pg_catalog, zulip;
WITH template AS (
    SELECT stream.*, nobody.usergroup_ptr_id AS nobody, everyone.usergroup_ptr_id AS everyone
    FROM zerver_stream AS stream JOIN zerver_userprofile AS bot ON bot.id = :bot AND bot.realm_id = stream.realm_id
    JOIN zerver_namedusergroup AS nobody ON nobody.realm_id = bot.realm_id
        AND nobody.name = 'role:nobody' AND nobody.is_system_group
    JOIN zerver_namedusergroup AS everyone ON everyone.realm_id = bot.realm_id
        AND everyone.name = 'role:everyone' AND everyone.is_system_group
    WHERE stream.name = 'general' AND NOT stream.deactivated
)
INSERT INTO zerver_stream
SELECT channel.* FROM template CROSS JOIN (VALUES
    ('Bot delivery public fixture', false), ('Bot delivery owner fixture', true), ('Bot delivery restricted fixture', true)
) AS test(name, restricted)
CROSS JOIN LATERAL jsonb_populate_record(NULL::zerver_stream, to_jsonb(template) || jsonb_build_object(
    'id', nextval('zerver_stream_id_seq'), 'name', test.name, 'invite_only', test.restricted,
    'history_public_to_subscribers', NOT test.restricted, 'is_web_public', false,
    'first_message_id', NULL, 'recipient_id', NULL, 'folder_id', NULL, 'topics_policy', 0,
    'subscriber_count', 0, 'is_recently_active', true, 'can_send_message_group_id', template.everyone,
    'can_create_topic_group_id', template.everyone, 'can_subscribe_group_id', template.nobody,
    'can_add_subscribers_group_id', template.nobody, 'can_administer_channel_group_id', template.nobody
)) AS channel;
WITH recipients AS (
    INSERT INTO zerver_recipient (type, type_id)
    SELECT 2, id FROM zerver_stream WHERE name LIKE 'Bot delivery % fixture' AND recipient_id IS NULL
    RETURNING id, type_id
)
UPDATE zerver_stream AS channel SET recipient_id = recipient.id
FROM recipients AS recipient WHERE channel.id = recipient.type_id;
INSERT INTO zerver_subscription (active, is_user_active, is_muted, color, pin_to_top, recipient_id, user_profile_id)
SELECT true, true, false, '#76ce90', false, channel.recipient_id, :member
FROM zerver_stream AS channel JOIN zerver_userprofile AS bot ON bot.id = :bot AND bot.realm_id = channel.realm_id
WHERE channel.name LIKE 'Bot delivery % fixture'
UNION ALL
SELECT true, true, false, '#76ce90', false, channel.recipient_id, bot.bot_owner_id
FROM zerver_stream AS channel JOIN zerver_userprofile AS bot ON bot.id = :bot AND bot.realm_id = channel.realm_id
WHERE channel.name = 'Bot delivery owner fixture' AND bot.bot_owner_id <> :member;
UPDATE zerver_userprofile SET automatically_follow_topics_policy = 1 WHERE id = :bot;
SELECT string_agg(id::text, ' ' ORDER BY name) FROM zerver_stream
WHERE name LIKE 'Bot delivery % fixture';
COMMIT;
SQL
    )
    read -r invited public restricted <<<"$channel_ids"
    test -n "$restricted"
    request() {
        local expected=$1 path=$2 status
        shift 2
        status=$(native_test_request "$scratch/bot-channel-headers" "$scratch/bot-channel-body" \
            --silent --show-error --max-time 35 --noproxy '*' --cacert "$certificate" \
            --resolve "$ZULIP_NATIVE_HOST:$ZULIP_NATIVE_HTTPS_PORT:127.0.0.1" \
            "$@" "$ZULIP_NATIVE_BROWSER_ORIGIN/api/v1/$path")
        if [ "$expected" != "$status" ]; then
            printf 'Expected HTTP %s, received %s for %s\n' "$expected" "$status" "$path" >&2
            return 1
        fi
    }
    body="$scratch/bot-channel-body"
    member_auth=(--config "$scratch/rotation-member-channel-auth")
    bot_auth=(--config "$scratch/rotation-bot-channel-auth")
    request 200 register "${member_auth[@]}" --data-urlencode 'event_types=["message"]'
    member_queue=$(jq -er '.queue_id | strings' "$body")
    request 200 messages "${bot_auth[@]}" --data-urlencode type=channel --data-urlencode "to=$public" \
        --data-urlencode 'topic=bot channel delivery' --data-urlencode 'content=Bot sends to an ordinary public channel'
    outgoing=$(jq -er --arg id "$public" 'select(.message_url | contains("/channel/" + $id + "-")) | .id | numbers' "$body")
    request 200 events "${member_auth[@]}" --get --data-urlencode "queue_id=$member_queue" --data-urlencode last_event_id=-1
    jq -e --argjson message "$outgoing" --argjson bot "$bot" '
        any(.events[]; .type == "message" and .message.id == $message and .message.sender_id == $bot)
    ' "$body" >/dev/null
    request 200 events "${member_auth[@]}" --request DELETE --data-urlencode "queue_id=$member_queue"
    request 200 messages "${bot_auth[@]}" --data-urlencode type=channel --data-urlencode "to=$invited" \
        --data-urlencode 'topic=bot channel delivery' --data-urlencode 'content=Bot sends through its owner membership'
    private_message=$(jq -er --arg id "$invited" '
        select(.message_link == .message_url and (.message_url | contains("/channel/" + $id + "/"))) | .id | numbers
    ' "$body")
    request 501 messages "${bot_auth[@]}" --data-urlencode type=channel --data-urlencode "to=$restricted" \
        --data-urlencode 'topic=bot channel delivery' --data-urlencode 'content=Bot cannot post to this channel'
    query --set=bot="$bot" --set=public="$public" <<'SQL'
INSERT INTO zulip.zerver_subscription (active, is_user_active, is_muted, color, pin_to_top, recipient_id, user_profile_id)
SELECT true, true, false, '#76ce90', false, recipient_id, :bot FROM zulip.zerver_stream WHERE id = :public;
SQL
    request 200 register "${bot_auth[@]}" --data-urlencode 'event_types=["message"]'
    bot_queue=$(jq -er '.queue_id | strings' "$body")
    request 200 messages "${member_auth[@]}" --data-urlencode type=channel --data-urlencode "to=$public" \
        --data-urlencode 'topic=bot channel delivery' --data-urlencode 'content=A subscribed bot receives channel messages'
    incoming=$(jq -er '.id | numbers' "$body")
    request 200 events "${bot_auth[@]}" --get --data-urlencode "queue_id=$bot_queue" --data-urlencode last_event_id=-1
    jq -e --argjson message "$incoming" --argjson member "$member" '
        any(.events[]; .type == "message" and .message.id == $message and .message.sender_id == $member)
    ' "$body" >/dev/null
    request 200 events "${bot_auth[@]}" --request DELETE --data-urlencode "queue_id=$bot_queue"
    test "$(query --set=outgoing="$outgoing" --set=incoming="$incoming" --set=private="$private_message" \
        --set=bot="$bot" --set=member="$member" <<'SQL'
SELECT EXISTS (SELECT FROM zulip.zerver_usermessage WHERE message_id = :outgoing AND user_profile_id = :member)
    AND EXISTS (SELECT FROM zulip.zerver_usermessage WHERE message_id = :private AND user_profile_id = :member)
    AND NOT EXISTS (SELECT FROM zulip.zerver_usermessage WHERE message_id IN (:outgoing, :private) AND user_profile_id = :bot)
    AND EXISTS (SELECT FROM zulip.zerver_usermessage WHERE message_id = :incoming AND user_profile_id = :bot)
    AND NOT EXISTS (SELECT FROM zulip.zerver_message WHERE content = 'Bot cannot post to this channel')
    AND NOT EXISTS (SELECT FROM zulip.zerver_usertopic WHERE user_profile_id = :bot AND topic_name = 'bot channel delivery');
SQL
)" = t
    printf 'Native generic channel bots respected posting access, hid a private channel name and received subscribed messages.\n'
)
