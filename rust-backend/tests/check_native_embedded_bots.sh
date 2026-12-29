# Sourced after the native embedded bot worker has started.
(
    set -Eeuo pipefail
    trap 'printf "Embedded bot fixture failed at line %s\n" "$LINENO" >&2' ERR
    fixture="$scratch/bot-rotation-fixtures"
    member=$(jq -er '."rotation-member".id | numbers' "$fixture")
    peer=$(jq -er '."rotation-admin".id | numbers' "$fixture")
    jq -er '."rotation-member" | "user = \"" + .email + ":" + .key + "\""' "$fixture" \
        >"$scratch/embedded-bot-member-auth"
    bot=$(query <<'SQL'
WITH original AS MATERIALIZED (
    SELECT account.*, nextval('zulip.zerver_userprofile_id_seq')::integer AS new_id
    FROM zulip.zerver_userprofile account WHERE email = 'rotation-bot@example.test'
), inbox AS (
    INSERT INTO zulip.zerver_recipient (type_id, type) SELECT new_id, 1 FROM original RETURNING id, type_id
), account AS (
    INSERT INTO zulip.zerver_userprofile
    SELECT bot.* FROM original JOIN inbox ON inbox.type_id = original.new_id
    CROSS JOIN LATERAL jsonb_populate_record(NULL::zulip.zerver_userprofile, to_jsonb(original) || jsonb_build_object(
        'id', original.new_id, 'recipient_id', inbox.id, 'uuid', gen_random_uuid(),
        'email', 'hello-bot@example.test', 'delivery_email', 'hello-bot@example.test',
        'api_key', replace(gen_random_uuid()::text, '-', ''), 'full_name', 'Hello World',
        'bot_type', 4, 'can_create_users', false
    )) bot RETURNING id
)
INSERT INTO zulip.zerver_service (name, base_url, token, interface, user_profile_id)
SELECT 'helloworld', '', '', 1, id FROM account RETURNING user_profile_id;
SQL
    )
    channel=$(query --set=member="$member" --set=bot="$bot" <<'SQL'
WITH channel AS (
    SELECT stream.id, stream.recipient_id FROM zulip.zerver_stream stream
    JOIN zulip.zerver_userprofile account ON account.realm_id=stream.realm_id AND account.id=:member
    WHERE stream.name='general' AND NOT stream.deactivated
), subscriptions AS (
    INSERT INTO zulip.zerver_subscription (active,is_user_active,is_muted,color,pin_to_top,recipient_id,user_profile_id)
    SELECT true,true,false,'#76ce90',false,channel.recipient_id,account.id
    FROM channel CROSS JOIN zulip.zerver_userprofile account
    WHERE account.id IN (:member,:bot)
    ON CONFLICT DO NOTHING
)
SELECT id FROM channel;
SQL
    )
    test -n "$channel"

    send() {
        local type=$1 recipients=$2 content=$3 status
        local body="$scratch/native-embedded-bot-response"
        local -a topic=()
        if [ "$type" = channel ]; then
            topic=(--data-urlencode 'topic=embedded bot topic')
        fi
        status=$(native_test_request "$scratch/native-embedded-bot-headers" "$body" \
            --silent --show-error --max-time 35 --noproxy '*' --cacert "$certificate" \
            --resolve "$ZULIP_NATIVE_HOST:$ZULIP_NATIVE_HTTPS_PORT:127.0.0.1" \
            --config "$scratch/embedded-bot-member-auth" --data-urlencode "type=$type" \
            --data-urlencode "to=$recipients" "${topic[@]}" \
            --data-urlencode "content=$content" "$ZULIP_NATIVE_BROWSER_ORIGIN/api/v1/messages")
        if [ "$status" != 200 ]; then
            printf 'Expected HTTP 200 for a %s message, received %s\n' "$type" "$status" >&2
            jq -r '.msg // ""' "$body" >&2
            return 1
        fi
        jq -er '.id | numbers' "$body"
    }

    plain=$(send channel "$channel" 'An ordinary channel message')
    silent=$(send channel "$channel" "@_**Hello World|$bot** a silent mention")
    direct=$(send direct "[$bot]" 'Start a direct conversation')
    group=$(send direct "[$bot,$peer]" 'Start a group conversation')
    mention=$(send channel "$channel" "@**Hello World|$bot** a channel mention")
    for attempt in {1..100}; do
        handled=$(query --set=bot="$bot" --set=direct="$direct" --set=group="$group" --set=mention="$mention" <<'SQL'
SELECT count(*)=3 AND bool_and(job.handled AND job.payload='' AND job.reply IS NULL
    AND (receipt.flags & 1) <> 0)
FROM zulip.native_outgoing_webhook job JOIN zulip.zerver_usermessage receipt
    ON receipt.message_id=job.message_id AND receipt.user_profile_id=:bot
WHERE job.message_id IN (:direct,:group,:mention);
SQL
)
        if [ "$handled" = t ]; then
            break
        fi
        sleep .2
    done
    test "$handled" = t
    test "$(query --set=bot="$bot" --set=member="$member" --set=peer="$peer" --set=channel="$channel" \
        --set=direct="$direct" --set=group="$group" --set=mention="$mention" --set=plain="$plain" --set=silent="$silent" <<'SQL'
SELECT count(*)=3 AND count(DISTINCT original.id)=3
    AND bool_and(reply.content='beep boop' AND client.name='Internal'
        AND (original.id<>:mention OR (reply.is_channel_message AND reply.subject='embedded bot topic'
            AND recipient.type_id=:channel))
        AND (original.id<>:group OR (recipient.type=3 AND (
            SELECT count(*) FROM zulip.zerver_usermessage receipt
            WHERE receipt.message_id=reply.id AND receipt.user_profile_id IN (:member,:peer)
        )=2)))
    AND NOT EXISTS (SELECT FROM zulip.native_outgoing_webhook job JOIN zulip.zerver_message message
        ON message.id=job.message_id WHERE job.message_id IN (:plain,:silent) OR message.sender_id=:bot)
FROM zulip.zerver_message reply
JOIN zulip.zerver_message original ON original.recipient_id=reply.recipient_id
    AND original.id IN (:direct,:group,:mention)
JOIN zulip.zerver_client client ON client.id=reply.sending_client_id
JOIN zulip.zerver_recipient recipient ON recipient.id=reply.recipient_id
WHERE reply.sender_id=:bot;
SQL
)" = t
    printf 'Native Hello World replied once in direct, group, and channel conversations.\n'
)
