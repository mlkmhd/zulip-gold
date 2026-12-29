# Source with the native embedded worker and bot creation policy active.
(
    set -Eeuo pipefail
    trap 'printf "Followup bot fixture failed at line %s\n" "$LINENO" >&2' ERR
    auth="$scratch/embedded-bot-creation/owner-auth"
    test -s "$auth"
    request() {
        local expected=$1 path=$2 status
        shift 2
        status=$(native_test_request "$scratch/followup-headers" "$scratch/followup-body" \
            --silent --show-error --noproxy '*' --max-time 35 --cacert "$certificate" \
            --resolve "$ZULIP_NATIVE_HOST:$ZULIP_NATIVE_HTTPS_PORT:127.0.0.1" --config "$auth" \
            "$@" "$ZULIP_NATIVE_BROWSER_ORIGIN/api/v1/$path")
        test "$status" = "$expected"
    }
    channel=$(query --set=owner="$owner" <<'SQL'
WITH template AS (
    SELECT stream.* FROM zulip.zerver_stream stream JOIN zulip.zerver_userprofile owner
      ON owner.realm_id=stream.realm_id
    WHERE stream.name='general' AND owner.delivery_email=:'owner'
)
INSERT INTO zulip.zerver_stream
SELECT new_channel.* FROM template CROSS JOIN LATERAL
    jsonb_populate_record(NULL::zulip.zerver_stream, to_jsonb(template) || jsonb_build_object(
      'id', nextval('zulip.zerver_stream_id_seq'), 'name', 'Native followup test',
      'recipient_id',NULL, 'first_message_id',NULL, 'subscriber_count',0
    )) new_channel RETURNING id;
SQL
    )
    query --set=channel="$channel" <<'SQL'
WITH inbox AS (
    INSERT INTO zulip.zerver_recipient (type_id,type) VALUES (:channel,2) RETURNING id
)
UPDATE zulip.zerver_stream SET recipient_id=inbox.id
FROM inbox WHERE zerver_stream.id=:channel;
SQL
    request 200 register --data-urlencode 'event_types=["realm_embedded_bots"]'
    jq -e 'any(.realm_embedded_bots[]; .name=="followup" and .config.stream=="followup")' \
        "$scratch/followup-body" >/dev/null
    queue=$(jq -er '.queue_id | strings' "$scratch/followup-body")
    request 200 events --request DELETE --data-urlencode "queue_id=$queue"
    request 200 bots --data-urlencode 'bot_type=4' --data-urlencode 'full_name=Native Followup' \
        --data-urlencode 'short_name=followup-test' --data-urlencode 'service_name=followup' \
        --data-urlencode 'config_data={"stream":"Native followup test"}'
    bot=$(jq -er '.user_id | numbers' "$scratch/followup-body")
    test "$(query --set=bot="$bot" <<'SQL'
SELECT service.name='followup' AND configuration.value='Native followup test'
FROM zulip.zerver_service service JOIN zulip.zerver_botconfigdata configuration
    ON configuration.bot_profile_id=service.user_profile_id AND configuration.key='stream'
WHERE service.user_profile_id=:bot;
SQL
)" = t
    request 200 messages --data-urlencode type=direct --data-urlencode "to=[$bot]" \
        --data-urlencode 'content=Forward this agenda item.'
    message=$(jq -er '.id | numbers' "$scratch/followup-body")
    for attempt in {1..100}; do
        handled=$(query --set=message="$message" --set=bot="$bot" <<'SQL'
SELECT handled AND payload='' FROM zulip.native_outgoing_webhook job
JOIN zulip.zerver_service service ON service.id=job.service_id
WHERE job.message_id=:message AND service.user_profile_id=:bot;
SQL
)
        if [ "$handled" = t ]; then
            break
        fi
        sleep .2
    done
    test "$handled" = t
    test "$(query --set=bot="$bot" --set=channel="$channel" --set=owner="$owner" <<'SQL'
SELECT count(*)=1 AND bool_and(message.content='from ' || owner.email || ': Forward this agenda item.'
    AND message.subject=owner.email AND message.is_channel_message AND client.name='Internal')
FROM zulip.zerver_message message
JOIN zulip.zerver_stream channel ON channel.recipient_id=message.recipient_id AND channel.id=:channel
JOIN zulip.zerver_userprofile owner ON owner.delivery_email=:'owner'
JOIN zulip.zerver_client client ON client.id=message.sending_client_id
WHERE message.sender_id=:bot;
SQL
)" = t
    printf 'Native Followup posted to its configured channel with the original sender in the topic.\n'
)
