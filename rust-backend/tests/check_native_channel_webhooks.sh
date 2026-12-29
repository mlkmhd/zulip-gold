# Sourced after the direct-message webhook fixture.
(
    set -Eeuo pipefail
    trap 'printf "Channel webhook fixture failed at line %s\n" "$LINENO" >&2' ERR
    bot=$(query -c "SELECT id FROM zulip.zerver_userprofile WHERE email='webhook-bot@example.test'")
    member=$(jq -er '."rotation-member".id | numbers' "$scratch/bot-rotation-fixtures")
    channel=$(query --set=member="$member" --set=bot="$bot" <<'SQL'
BEGIN;
UPDATE zulip.zerver_userprofile SET is_active=true WHERE id=:bot;
UPDATE zulip.zerver_service SET base_url='http://webhook-fixture.test/mention', interface=1
WHERE user_profile_id=:bot;
WITH template AS (
    SELECT channel.*, everyone.usergroup_ptr_id AS everyone
    FROM zulip.zerver_stream channel JOIN zulip.zerver_userprofile account
        ON account.realm_id=channel.realm_id AND account.id=:member
    JOIN zulip.zerver_namedusergroup everyone ON everyone.realm_id=account.realm_id
        AND everyone.is_system_group AND everyone.name='role:everyone'
    WHERE channel.name='general' AND NOT channel.deactivated
)
INSERT INTO zulip.zerver_stream
SELECT fixture.* FROM template CROSS JOIN LATERAL
    jsonb_populate_record(NULL::zulip.zerver_stream, to_jsonb(template) || jsonb_build_object(
        'id', nextval('zulip.zerver_stream_id_seq'), 'name', 'Native webhook channel',
        'date_created', clock_timestamp(), 'recipient_id', NULL, 'first_message_id', NULL,
        'subscriber_count', 0, 'invite_only', false, 'history_public_to_subscribers', true,
        'is_web_public', false, 'can_send_message_group_id', template.everyone,
        'can_create_topic_group_id', template.everyone
    )) fixture;
WITH recipient AS (
    INSERT INTO zulip.zerver_recipient (type,type_id)
    SELECT 2,id FROM zulip.zerver_stream WHERE name='Native webhook channel' AND recipient_id IS NULL
    RETURNING id,type_id
)
UPDATE zulip.zerver_stream channel SET recipient_id=recipient.id
FROM recipient WHERE channel.id=recipient.type_id;
INSERT INTO zulip.zerver_subscription (active,is_user_active,is_muted,color,pin_to_top,recipient_id,user_profile_id)
SELECT true,true,false,'#76ce90',false,channel.recipient_id,account.id
FROM zulip.zerver_stream channel CROSS JOIN zulip.zerver_userprofile account
WHERE channel.name='Native webhook channel' AND account.id IN (:member,:bot);
SELECT id FROM zulip.zerver_stream WHERE name='Native webhook channel';
COMMIT;
SQL
    )
    test -n "$channel"

    send() {
        local body="$scratch/native-channel-webhook-response" status
        status=$(native_test_request "$scratch/channel-webhook-headers" "$body" --silent --show-error \
            --max-time 35 --noproxy '*' --cacert "$certificate" \
            --resolve "$ZULIP_NATIVE_HOST:$ZULIP_NATIVE_HTTPS_PORT:127.0.0.1" \
            --config "$scratch/webhook-member-auth" --data-urlencode type=channel \
            --data-urlencode "to=$channel" --data-urlencode 'topic=webhook topic' --data-urlencode "content=$1" \
            "$ZULIP_NATIVE_BROWSER_ORIGIN/api/v1/messages")
        test "$status" = 200
        jq -er '.id | numbers' "$body"
    }

    wait_handled() {
        local message=$1
        for attempt in {1..100}; do
            if [ "$(query --set=message="$message" --set=bot="$bot" <<'SQL'
SELECT q.handled AND q.payload='' AND (receipt.flags & 9) = 9
FROM zulip.native_outgoing_webhook q JOIN zulip.zerver_usermessage receipt
    ON receipt.message_id=q.message_id AND receipt.user_profile_id=:bot
WHERE q.message_id=:message;
SQL
)" = t ]; then
                return 0
            fi
            sleep .2
        done
        printf 'The channel webhook worker did not handle message %s\n' "$message" >&2
        return 1
    }

    plain=$(send 'Ordinary channel message')
    silent=$(send "@_**Native webhook bot|$bot** silent channel mention")
    inline=$(send "\`@**Native webhook bot|$bot**\` in an inline code span")
    generic=$(send "@**Native webhook bot|$bot** a Generic channel webhook")
    wait_handled "$generic"
    query --set=bot="$bot" <<'SQL'
UPDATE zulip.zerver_service SET base_url='http://webhook-fixture.test/slack', interface=2
WHERE user_profile_id=:bot;
SQL
    slack=$(send "@**Native webhook bot|$bot** a Slack channel webhook")
    wait_handled "$slack"

    test "$(query --set=channel="$channel" --set=bot="$bot" --set=plain="$plain" --set=silent="$silent" --set=inline="$inline" <<'SQL'
SELECT count(*) = 2 AND count(*) FILTER (WHERE content='Channel **reply**') = 1
    AND count(*) FILTER (WHERE content='Slack channel **reply**') = 1
    AND bool_and(message.is_channel_message AND message.subject='webhook topic')
    AND NOT EXISTS (SELECT FROM zulip.native_outgoing_webhook WHERE message_id IN (:plain,:silent,:inline))
FROM zulip.zerver_message message JOIN zulip.zerver_stream channel ON channel.recipient_id=message.recipient_id
WHERE channel.id=:channel AND message.sender_id=:bot;
SQL
)" = t
    webhook_fixture_log | jq -se --argjson generic "$generic" --argjson member "$member" --arg channel "$channel" '
        ([.[] | select(.trigger == "mention")] | length) == 1 and
        any(.[]; .trigger == "mention" and .message.id == $generic and .message.sender_id == $member
            and .message.display_recipient == "Native webhook channel" and .message.subject == "webhook topic"
            and (.message.stream_id | tostring) == $channel) and
        ([.[] | select(has("form"))] | length) == 1 and
        any(.[]; .form? | strings | contains("channel_id=C" + $channel)
            and contains("trigger_word=mention") and contains("a+Slack+channel+webhook"))
    ' >/dev/null
    printf 'Native channel webhooks treated only active bot mentions as triggers and delivered Generic and Slack replies in the original topic.\n'

    query --set=bot="$bot" <<'SQL'
UPDATE zulip.zerver_service SET base_url='http://webhook-fixture.test/widget', interface=1
WHERE user_profile_id=:bot;
SQL
    widget_trigger=$(send "@**Native webhook bot|$bot** a message with choices")
    wait_handled "$widget_trigger"
    widget_reply=$(query --set=channel="$channel" --set=bot="$bot" <<'SQL'
SELECT message.id FROM zulip.zerver_message message
JOIN zulip.zerver_stream channel ON channel.recipient_id=message.recipient_id
WHERE channel.id=:channel AND message.sender_id=:bot AND message.subject='webhook topic'
  AND message.content='Channel **choice**';
SQL
)
    test -n "$widget_reply"
    test "$(query --set=message="$widget_trigger" <<'SQL'
SELECT handled AND reply IS NULL AND reply_widget IS NULL
FROM zulip.native_outgoing_webhook WHERE message_id=:message;
SQL
)" = t
    status=$(native_test_request "$scratch/channel-webhook-headers" "$scratch/native-channel-webhook-response" \
        --silent --show-error --max-time 35 --noproxy '*' --cacert "$certificate" \
        --resolve "$ZULIP_NATIVE_HOST:$ZULIP_NATIVE_HTTPS_PORT:127.0.0.1" --config "$scratch/webhook-member-auth" \
        "$ZULIP_NATIVE_BROWSER_ORIGIN/api/v1/messages/$widget_reply")
    test "$status" = 200
    jq -e --argjson bot "$bot" '.message | .sender_id == $bot and
        (.submessages | length == 1 and (.[0] | .msg_type == "widget" and
            (.content | fromjson) == {"widget_type":"zform","extra_data":{"type":"choices",
              "heading":"Choose an action","choices":[{"short_name":"yes","long_name":"Proceed","reply":"Proceed"}]}}))' \
        "$scratch/native-channel-webhook-response" >/dev/null

    status=$(native_test_request "$scratch/channel-webhook-headers" "$scratch/native-channel-webhook-response" \
        --silent --show-error --max-time 35 --noproxy '*' --cacert "$certificate" \
        --resolve "$ZULIP_NATIVE_HOST:$ZULIP_NATIVE_HTTPS_PORT:127.0.0.1" --config "$scratch/webhook-member-auth" \
        --data-urlencode type=channel --data-urlencode "to=$channel" --data-urlencode 'topic=webhook topic' \
        --data-urlencode 'content=Choose a color' \
        --data-urlencode 'widget_content={"widget_type":"zform","extra_data":{"type":"choices","heading":"Pick","choices":[{"short_name":"blue","long_name":"Blue","reply":"Blue"}]}}' \
        "$ZULIP_NATIVE_BROWSER_ORIGIN/api/v1/messages")
    test "$status" = 200
    widget_message=$(jq -er 'select((.ignored_parameters // []) | length == 0) | .id | numbers' "$scratch/native-channel-webhook-response")
    test "$(query --set=message="$widget_message" <<'SQL'
SELECT count(*) FROM zulip.zerver_submessage WHERE message_id=:message AND msg_type='widget';
SQL
)" = 1
    printf 'Native HTTP and Generic webhook replies preserved choice widgets.\n'

    query --set=channel="$channel" --set=bot="$bot" <<'SQL'
UPDATE zulip.zerver_subscription subscription SET active=false
FROM zulip.zerver_stream channel
WHERE channel.id=:channel AND channel.recipient_id=subscription.recipient_id
  AND subscription.user_profile_id=:bot;
UPDATE zulip.zerver_service SET base_url='http://webhook-fixture.test/mention', interface=1
WHERE user_profile_id=:bot;
SQL
    public_trigger=$(send "@**Native webhook bot|$bot** a public channel mention while unsubscribed")
    for attempt in {1..100}; do
        handled=$(query --set=message="$public_trigger" <<'SQL'
SELECT handled AND payload='' FROM zulip.native_outgoing_webhook WHERE message_id=:message;
SQL
)
        if [ "$handled" = t ]; then break; fi
        sleep .2
    done
    test "$handled" = t
    test "$(query --set=channel="$channel" --set=bot="$bot" --set=trigger="$public_trigger" <<'SQL'
SELECT count(*) = 1 AND NOT EXISTS (
    SELECT FROM zulip.zerver_usermessage WHERE message_id=:trigger AND user_profile_id=:bot
) AND NOT EXISTS (
    SELECT FROM zulip.zerver_subscription subscription JOIN zulip.zerver_stream channel
        ON channel.recipient_id=subscription.recipient_id
    WHERE channel.id=:channel AND subscription.user_profile_id=:bot AND subscription.active
)
FROM zulip.zerver_message message JOIN zulip.zerver_stream channel ON channel.recipient_id=message.recipient_id
WHERE channel.id=:channel AND message.is_channel_message AND message.sender_id=:bot
  AND message.id>:trigger AND message.subject='webhook topic' AND message.content='Channel **reply**';
SQL
)" = t
    webhook_fixture_log | jq -se --argjson message "$public_trigger" --argjson member "$member" '
        any(.[]; .trigger == "mention" and .message.id == $message and .message.sender_id == $member
            and .message.display_recipient == "Native webhook channel" and .message.subject == "webhook topic")
    ' >/dev/null
    printf 'Native public channel mentions delivered webhooks and kept the bot unsubscribed.\n'
)
