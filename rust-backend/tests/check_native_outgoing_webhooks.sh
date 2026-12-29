# Sourced after creating the test accounts and starting the outgoing webhook worker.
(
    set -Eeuo pipefail
    fixture="$scratch/bot-rotation-fixtures"
    member=$(jq -er '."rotation-member".id | numbers' "$fixture")
    peer=$(jq -er '."rotation-admin".id | numbers' "$fixture")
    jq -er '."rotation-member" | "user = \"" + .email + ":" + .key + "\""' "$fixture"         >"$scratch/webhook-member-auth"
    bot=$(query <<'SQL'
WITH bot AS MATERIALIZED (
    SELECT account.*, nextval('zulip.zerver_userprofile_id_seq')::integer AS new_id
    FROM zulip.zerver_userprofile account WHERE email = 'rotation-bot@example.test'
), inbox AS (
    INSERT INTO zulip.zerver_recipient (type_id, type) SELECT new_id, 1 FROM bot RETURNING id, type_id
), account AS (
    INSERT INTO zulip.zerver_userprofile
    SELECT account.* FROM bot JOIN inbox ON inbox.type_id = bot.new_id
    CROSS JOIN LATERAL jsonb_populate_record(NULL::zulip.zerver_userprofile, to_jsonb(bot) || jsonb_build_object(
        'id', bot.new_id, 'recipient_id', inbox.id, 'uuid', gen_random_uuid(),
        'email', 'webhook-bot@example.test', 'delivery_email', 'webhook-bot@example.test',
        'api_key', replace(gen_random_uuid()::text, '-', ''), 'full_name', 'Native webhook bot',
        'bot_type', 3, 'can_create_users', false
    )) account RETURNING id
)
INSERT INTO zulip.zerver_service (name, base_url, token, interface, user_profile_id)
SELECT 'webhook-fixture', 'http://webhook-fixture.test/reply', 'native-webhook-fixture-token', 1, id
FROM account RETURNING user_profile_id;
SQL
    )
    test -n "$bot"

    body="$scratch/native-webhook-response"
    request() {
        local expected=$1 path=$2 status
        shift 2
        status=$(native_test_request "$scratch/webhook-headers" "$body"             --silent --show-error --max-time 35 --noproxy '*' --cacert "$certificate"             --resolve "$ZULIP_NATIVE_HOST:$ZULIP_NATIVE_HTTPS_PORT:127.0.0.1"             --config "$scratch/webhook-member-auth" "$@"             "$ZULIP_NATIVE_BROWSER_ORIGIN/api/v1/$path")
        if [ "$expected" != "$status" ]; then
            printf 'Expected HTTP %s, received %s for %s\n' "$expected" "$status" "$path" >&2
            return 1
        fi
    }

    send() {
        request 200 messages --data-urlencode type=direct --data-urlencode "to=[$bot]"             --data-urlencode "content=$1"
        jq -er '.id | numbers' "$body"
    }

    wait_handled() {
        local message=$1
        for attempt in {1..100}; do
            if [ "$(query --set=message="$message" --set=bot="$bot" <<'SQL'
SELECT q.handled AND q.payload = '' AND q.reply IS NULL AND (receipt.flags & 1) <> 0
FROM zulip.native_outgoing_webhook q
JOIN zulip.zerver_usermessage receipt ON receipt.message_id = q.message_id AND receipt.user_profile_id = :bot
WHERE q.message_id = :message;
SQL
)" = t ]; then
                return 0
            fi
            sleep .2
        done
        printf 'The outgoing webhook worker did not handle message %s\n' "$message" >&2
        return 1
    }

    request 200 register --data-urlencode 'event_types=["message"]'
    queue=$(jq -er '.queue_id | strings' "$body")
    first=$(send 'Test a native webhook direct message')
    wait_handled "$first"
    reply=$(query --set=message="$first" --set=bot="$bot" --set=member="$member" <<'SQL'
SELECT response.id FROM zulip.zerver_message response
JOIN zulip.zerver_message request ON request.id = :message
JOIN zulip.zerver_usermessage receipt ON receipt.message_id = response.id AND receipt.user_profile_id = :member
JOIN zulip.zerver_client client ON client.id = response.sending_client_id
WHERE response.sender_id = :bot AND response.recipient_id = request.recipient_id
    AND response.content = 'Webhook **reply**'
    AND response.rendered_content LIKE '%<strong>reply</strong>%'
    AND client.name = 'OutgoingWebhookResponse';
SQL
    )
    test -n "$reply"
    for attempt in {1..50}; do
        request 200 events --get --data-urlencode "queue_id=$queue"             --data-urlencode last_event_id=-1 --data-urlencode dont_block=true
        if jq -e --argjson reply "$reply" --argjson bot "$bot" '
            any(.events[]; .type == "message" and .message.id == $reply and .message.sender_id == $bot)
        ' "$body" >/dev/null; then
            break
        fi
        sleep .2
    done
    jq -e --argjson reply "$reply" 'any(.events[]; .type == "message" and .message.id == $reply)' "$body" >/dev/null
    request 200 events --request DELETE --data-urlencode "queue_id=$queue"

    query --set=bot="$bot" <<'SQL'
UPDATE zulip.zerver_service SET base_url = 'http://webhook-fixture.test/no-reply' WHERE user_profile_id = :bot;
SQL
    second=$(send 'Test a native webhook with no response')
    wait_handled "$second"
    query --set=bot="$bot" <<'SQL'
UPDATE zulip.zerver_service SET interface = 2 WHERE user_profile_id = :bot;
SQL
    third=$(send 'Test a Slack webhook direct message')
    wait_handled "$third"
    test "$(query --set=bot="$bot" <<'SQL'
SELECT count(*) = 2 AND count(*) FILTER (
    WHERE content = 'Failure! Slack outgoing webhooks don''t support direct messages.'
) = 1 FROM zulip.zerver_message WHERE sender_id = :bot;
SQL
)" = t

    query --set=bot="$bot" <<'SQL'
UPDATE zulip.zerver_service SET base_url = 'http://webhook-fixture.test/reply', interface = 1 WHERE user_profile_id = :bot;
SQL
    request 200 messages --data-urlencode type=direct --data-urlencode "to=[$bot,$peer]" \
        --data-urlencode 'content=Test a native webhook in a group direct message'
    group=$(jq -er '.id | numbers' "$body")
    wait_handled "$group"
    test "$(query --set=group="$group" --set=bot="$bot" --set=member="$member" --set=peer="$peer" <<'SQL'
SELECT count(*) = 1
FROM zulip.zerver_message response
JOIN zulip.zerver_message request ON request.id = :group
JOIN zulip.zerver_recipient recipient ON recipient.id = request.recipient_id
WHERE response.sender_id = :bot AND response.recipient_id = request.recipient_id
    AND recipient.type = 3 AND response.content = 'Webhook **reply**'
    AND response.rendered_content LIKE '%<strong>reply</strong>%'
    AND (SELECT count(*) FROM zulip.zerver_usermessage receipt
        WHERE receipt.message_id = response.id AND receipt.user_profile_id IN (:member, :peer)) = 2;
SQL
)" = t
    policy=$(query --set=member="$member" <<'SQL'
SELECT realm.direct_message_permission_group_id FROM zulip.zerver_realm realm
JOIN zulip.zerver_userprofile account ON account.realm_id = realm.id AND account.id = :member;
SQL
    )
    query --set=member="$member" <<'SQL'
UPDATE zulip.zerver_realm realm SET direct_message_permission_group_id = nobody.usergroup_ptr_id
FROM zulip.zerver_userprofile account, zulip.zerver_namedusergroup nobody
WHERE account.id = :member AND account.realm_id = realm.id AND nobody.realm_id = realm.id
    AND nobody.name = 'role:nobody' AND nobody.is_system_group;
SQL
    request 501 messages --data-urlencode type=direct --data-urlencode "to=[$bot,$peer]" \
        --data-urlencode 'content=The webhook must observe group direct-message policy'
    query --set=member="$member" --set=policy="$policy" <<'SQL'
UPDATE zulip.zerver_realm realm SET direct_message_permission_group_id = :policy
FROM zulip.zerver_userprofile account WHERE account.id = :member AND account.realm_id = realm.id;
SQL

    # A queued retry can outlive the bot's active account.
    query --set=bot="$bot" --set=first="$first" <<'SQL'
BEGIN;
UPDATE zulip.zerver_userprofile SET is_active = false WHERE id = :bot;
UPDATE zulip.native_outgoing_webhook SET handled = false, payload = '{}', reply = NULL
WHERE message_id = :first AND service_id IN (SELECT id FROM zulip.zerver_service WHERE user_profile_id = :bot);
COMMIT;
SQL
    wait_handled "$first"
    test "$(query --set=bot="$bot" <<'SQL'
SELECT count(*) = 3 FROM zulip.zerver_message WHERE sender_id = :bot;
SQL
)" = t

    webhook_fixture_log | jq -se --argjson first "$first" --argjson second "$second" \
        --argjson member "$member" --argjson bot "$bot" --argjson group "$group" --argjson peer "$peer" '
        length == 3 and ([.[].message.id] == [$first, $second, $group]) and
        all(.[];
            .trigger == "direct_message" and .token == "native-webhook-fixture-token" and
            .bot_email == "webhook-bot@example.test" and .bot_full_name == "Native webhook bot" and
            .data == .message.content and .message.sender_id == $member and
            .message.type == "private" and .message.content_type == "text/x-markdown" and
            ([.message.display_recipient[].id] | sort) == (if .message.id == $group then [$member, $bot, $peer] else [$member, $bot] end | sort) and
            (.message | has("sender_delivery_email") | not))
    ' >/dev/null
    printf 'Native outgoing webhooks delivered personal and group replies, checked group permissions, and canceled work for an inactive bot.\n'
)
