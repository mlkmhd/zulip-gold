#!/bin/bash
# Use the root organization's disposable owner on the native HTTPS event profile.
set -Eeuo pipefail
umask 077

source "$(dirname -- "${BASH_SOURCE[0]}")/native_http_requests.sh"

origin=${1:?Pass the HTTPS organization origin}
certificate=${2:?Pass the trusted server certificate or CA bundle}
owner=${3:?Pass the disposable owner email}
password_file=${4:?Pass the disposable password file}
check_mode=${5:-enabled}
if [[ ! $origin =~ ^https://([a-z0-9.-]+)(:([0-9]+))?$ ]]; then
    echo "Expected a canonical HTTPS origin" >&2
    exit 1
fi
host=${BASH_REMATCH[1]}
port=${BASH_REMATCH[3]:-443}
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
trap 'printf "Native event check failed at line %s\n" "$LINENO" >&2' ERR

request() {
    local output=$1 path=$2
    shift 2
    native_test_request "$scratch/headers" "$scratch/$output.json" \
        --silent --show-error --max-time 35 --noproxy '*' \
        --cacert "$certificate" --resolve "$host:$port:127.0.0.1" "$@" "$origin$path"
}

expect_status() {
    if [ "$1" != "$2" ]; then
        printf 'Expected HTTP %s, received %s\n' "$2" "$1" >&2
        return 1
    fi
}

printf '%s' "$(cat "$password_file")" > "$scratch/login-password"
expect_status "$(request credentials /api/v1/fetch_api_key --data-urlencode "username=$owner" \
    --data-urlencode "password@$scratch/login-password" --data-urlencode client=NativeEventCheck)" 200
jq -er --arg owner "$owner" '
    select(.email == $owner and (.api_key | test("^[A-Za-z0-9]{32}$")))
    | "user = \"" + .email + ":" + .api_key + "\""
' "$scratch/credentials.json" >"$scratch/auth"
auth=(--config "$scratch/auth")
presence_registration=(--data-urlencode 'event_types=["presence"]'
    --data-urlencode 'fetch_event_types=["presence"]')
register_presence() {
    local name=$1
    shift
    expect_status "$(request "$name" /api/v1/register "${auth[@]}" \
        "${presence_registration[@]}" "$@")" 200
    jq -er 'select(.last_event_id == -1) | .queue_id | strings' "$scratch/$name.json"
}

if [ "$check_mode" = avatar_fallback ]; then
    expect_status "$(request owner_avatar /api/v1/users/me "${auth[@]}")" 200
    avatar=$(jq -er '.avatar_url | select(startswith("/user_avatars/") and endswith(".png"))' "$scratch/owner_avatar.json")
    expect_status "$(request default_avatar /static/images/default-avatar.png)" 200
    for variant in "$avatar" "${avatar%.png}-medium.png"; do
        expect_status "$(request stored_avatar "$variant")" 200
        cmp "$scratch/stored_avatar.json" "$scratch/default_avatar.json"
    done
    echo 'Fresh native accounts received the default avatar in both sizes over HTTPS.'
    exit 0
fi

if [ "$check_mode" = guest_subscription_visibility ]; then
    guest_fixture=${6:?Pass the disposable guest fixture}
    hidden=$(jq -er '.hidden_user | numbers' "$guest_fixture")
    jq -er '"user = \"" + .email + ":" + .api_key + "\""' "$guest_fixture" >"$scratch/guest-auth"
    jq -er '"user = \"" + .hidden_email + ":" + .hidden_api_key + "\""' "$guest_fixture" >"$scratch/hidden-auth"
    guest_auth=(--config "$scratch/guest-auth")
    hidden_auth=(--config "$scratch/hidden-auth")
    expect_status "$(request hidden_profile "/api/v1/users/$hidden" "${guest_auth[@]}")" 400
    expect_status "$(request registered_guest /api/v1/register "${guest_auth[@]}" \
        --data-urlencode 'event_types=["realm_user"]' --data-urlencode 'fetch_event_types=[]')" 200
    queue=$(jq -er '.queue_id | strings' "$scratch/registered_guest.json")
    events=(/api/v1/events "${guest_auth[@]}" --get --data-urlencode "queue_id=$queue")
    expect_status "$(request hidden_joined /api/v1/users/me/subscriptions "${hidden_auth[@]}" \
        --data-urlencode 'subscriptions=[{"name":"general"}]')" 200
    jq -e --arg hidden "$hidden" '.subscribed[$hidden] == ["general"]' "$scratch/hidden_joined.json" >/dev/null
    expect_status "$(request visibility_gained "${events[@]}" --data-urlencode last_event_id=-1)" 200
    cursor=$(jq -er --argjson hidden "$hidden" '
        .events[] | select(.type == "realm_user" and .op == "add"
            and .person.user_id == $hidden and .inaccessible_user == false
            and .person.full_name == "Native hidden summary author"
            and .person.email == ("user" + ($hidden | tostring) + "@example.test")
            and .person.delivery_email == null and .person.profile_data == {}
            and (.person.avatar_url | strings | length > 0)) | .id | numbers
    ' "$scratch/visibility_gained.json")
    expect_status "$(request visible_profile "/api/v1/users/$hidden" "${guest_auth[@]}")" 200
    jq -e --argjson hidden "$hidden" '.user.user_id == $hidden and .user.delivery_email == null' \
        "$scratch/visible_profile.json" >/dev/null
    expect_status "$(request hidden_left /api/v1/users/me/subscriptions "${hidden_auth[@]}" \
        --request DELETE --data-urlencode 'subscriptions=["general"]')" 200
    jq -e '.removed == ["general"]' "$scratch/hidden_left.json" >/dev/null
    expect_status "$(request visibility_lost "${events[@]}" --data-urlencode "last_event_id=$cursor")" 200
    jq -e --argjson hidden "$hidden" '
        any(.events[]; .type == "realm_user" and .op == "remove"
            and .person == {user_id: $hidden, full_name: "Unknown user"})
    ' "$scratch/visibility_lost.json" >/dev/null
    expect_status "$(request hidden_again "/api/v1/users/$hidden" "${guest_auth[@]}")" 400
    expect_status "$(request guest_queue_deleted /api/v1/events "${guest_auth[@]}" --request DELETE \
        --data-urlencode "queue_id=$queue")" 200
    echo 'Native channel membership delivered guest profile visibility changes over HTTPS.'
    exit 0
fi

if [ "$check_mode" = restricted_subscription ]; then
    owner_id=$(jq -er '.user_id | numbers' "$scratch/credentials.json")
    channel_name="Native restricted subscription ${scratch##*.}"
    expect_status "$(request created_channel /api/v1/channels/create "${auth[@]}" \
        --data-urlencode "name=$channel_name" --data-urlencode 'subscribers=[]' \
        --data-urlencode 'topics_policy="allow_empty_topic"' --data-urlencode announce=false)" 200
    joined=$(jq -cn --arg name "$channel_name" '[{name: $name}]')
    expect_status "$(request joined_channel /api/v1/users/me/subscriptions "${auth[@]}" \
        --data-urlencode "subscriptions=$joined")" 200
    jq -e --arg owner "$owner_id" --arg channel "$channel_name" '.subscribed[$owner] == [$channel]' \
        "$scratch/joined_channel.json" >/dev/null
    left=$(jq -cn --arg name "$channel_name" '[$name]')
    expect_status "$(request left_channel /api/v1/users/me/subscriptions "${auth[@]}" \
        --request DELETE --data-urlencode "subscriptions=$left")" 200
    jq -e --arg channel "$channel_name" '.removed == [$channel]' "$scratch/left_channel.json" >/dev/null
    if [ -n "${6:-}" ]; then
        shared_channel=$(jq -cn --arg name "$6" '[$name]')
        expect_status "$(request change_shared_channel /api/v1/users/me/subscriptions "${auth[@]}" \
            --request DELETE --data-urlencode "subscriptions=$shared_channel")" 501
    fi
    echo 'Native channel membership changed in a restricted directory without guest subscribers.'
    exit 0
fi

if [ "$check_mode" = widgets ]; then
    owner_id=$(jq -er '.user_id | numbers' "$scratch/credentials.json")
    channel_name="Native widget fixture ${scratch##*.}"
    expect_status "$(request widget_channel /api/v1/channels/create "${auth[@]}" \
        --data-urlencode "name=$channel_name" --data-urlencode 'subscribers=[]' \
        --data-urlencode 'topics_policy="allow_empty_topic"' --data-urlencode announce=false)" 200
    channel=$(jq -er '.id | numbers' "$scratch/widget_channel.json")
    subscription=$(jq -cn --arg name "$channel_name" '[{name: $name}]')
    expect_status "$(request widget_channel_joined /api/v1/users/me/subscriptions "${auth[@]}" \
        --data-urlencode "subscriptions=$subscription")" 200
    expect_status "$(request registered /api/v1/register "${auth[@]}" \
        --data-urlencode 'event_types=["message","submessage"]')" 200
    queue=$(jq -er '.queue_id | strings' "$scratch/registered.json")
    cursor=$(jq -er '.last_event_id | numbers' "$scratch/registered.json")

    widget_alert_words='["native-widget-fixture","برنامه"]'
    expect_status "$(request widget_alert_words /api/v1/users/me/alert_words "${auth[@]}" \
        --data-urlencode "alert_words=$widget_alert_words")" 200

    check_widget() {
        local body=$1 expected=$2 update=$3 alert=$4 message
        shift 4
        expect_status "$(request sent /api/v1/messages "${auth[@]}" \
            --data-urlencode "content=$body" "$@")" 200
        message=$(jq -er '.id | numbers' "$scratch/sent.json")
        expect_status "$(request stored "/api/v1/messages/$message" "${auth[@]}")" 200
        jq -e --argjson message "$message" --argjson owner "$owner_id" --argjson expected "$expected" \
            --argjson alert "$alert" '
            .message | ((.flags | index("has_alert_word") != null) == $alert)
            and (.submessages | length == 1 and (.[0] | .msg_type == "widget"
                and .message_id == $message and .sender_id == $owner and (.id | numbers)
                and (.content | fromjson) == $expected))
        ' "$scratch/stored.json" >/dev/null
        expect_status "$(request events /api/v1/events "${auth[@]}" --get \
            --data-urlencode "queue_id=$queue" --data-urlencode "last_event_id=$cursor")" 200
        jq -e --argjson message "$message" --slurpfile stored "$scratch/stored.json" '
            .events | any(.type == "message" and .message.id == $message
                and .message.submessages == $stored[0].message.submessages)
        ' "$scratch/events.json" >/dev/null
        cursor=$(jq -er '.events[-1].id | numbers' "$scratch/events.json")
        expect_status "$(request invalid /api/v1/submessage "${auth[@]}" \
            --data-urlencode "message_id=$message" --data-urlencode 'msg_type=vote' \
            --data-urlencode 'content={"type":"unknown"}')" 400
        expect_status "$(request updated /api/v1/submessage "${auth[@]}" \
            --data-urlencode "message_id=$message" --data-urlencode 'msg_type=vote' \
            --data-urlencode "content=$update")" 200
        expect_status "$(request update_events /api/v1/events "${auth[@]}" --get \
            --data-urlencode "queue_id=$queue" --data-urlencode "last_event_id=$cursor")" 200
        jq -e --argjson message "$message" --arg update "$update" '
            .events | any(.type == "submessage" and .message_id == $message and .content == $update)
        ' "$scratch/update_events.json" >/dev/null
        cursor=$(jq -er '.events[-1].id | numbers' "$scratch/update_events.json")
        expect_status "$(request stored_updated "/api/v1/messages/$message" "${auth[@]}")" 200
        jq -e --arg update "$update" '.message.submessages | length == 2 and .[1].content == $update' \
            "$scratch/stored_updated.json" >/dev/null
    }

    check_widget $'/poll Which option?\n- First\n* Second' \
        '{"widget_type":"poll","extra_data":{"question":"Which option?","options":["First","Second"]}}' \
        '{"type":"vote","key":"c1","vote":1}' false \
        --data-urlencode type=direct --data-urlencode "to=[$owner_id]"
    check_widget $'/todo برنامه\n- Review: Check messages\n- Ship' \
        '{"widget_type":"todo","extra_data":{"task_list_title":"برنامه","tasks":[{"task":"Review","desc":"Check messages"},{"task":"Ship","desc":""}]}}' \
        '{"type":"strike","key":"1"}' true \
        --data-urlencode type=channel --data-urlencode "to=$channel" --data-urlencode 'topic=Native widget fixture'
    expect_status "$(request queue_deleted /api/v1/events "${auth[@]}" --request DELETE \
        --data-urlencode "queue_id=$queue")" 200
    expect_status "$(request alert_message /api/v1/messages "${auth[@]}" \
        --data-urlencode type=channel --data-urlencode "to=$channel" \
        --data-urlencode 'topic=Native alert fixture' --data-urlencode 'content=An ordinary message')" 200
    alert_id=$(jq -er '.id | numbers' "$scratch/alert_message.json")
    expect_status "$(request edit_alert_message "/api/v1/messages/$alert_id" "${auth[@]}" \
        --request PATCH --data-urlencode 'content=برنامه تازه')" 200
    expect_status "$(request matched_edit "/api/v1/messages/$alert_id" "${auth[@]}")" 200
    jq -e '.message.flags | index("has_alert_word") != null' "$scratch/matched_edit.json" >/dev/null
    expect_status "$(request clear_alert_message "/api/v1/messages/$alert_id" "${auth[@]}" \
        --request PATCH --data-urlencode 'content=An ordinary message again')" 200
    expect_status "$(request unmatched_edit "/api/v1/messages/$alert_id" "${auth[@]}")" 200
    jq -e '.message.flags | index("has_alert_word") == null' "$scratch/unmatched_edit.json" >/dev/null

    expect_status "$(request remove_widget_alert_words /api/v1/users/me/alert_words "${auth[@]}" \
        --request DELETE --data-urlencode "alert_words=$widget_alert_words")" 200
    echo 'Native HTTPS saved poll and to-do widgets and updated Unicode alert flags on send and edit.'
    exit 0
fi

if [ "$check_mode" = interactions ]; then
    owner_id=$(jq -er '.user_id | numbers' "$scratch/credentials.json")
    expect_status "$(request sent /api/v1/messages "${auth[@]}" \
        --data-urlencode type=direct --data-urlencode "to=[$owner_id]" \
        --data-urlencode 'content=Native interaction fixture')" 200
    message=$(jq -er '.id | numbers' "$scratch/sent.json")
    path="/api/v1/messages/$message"
    expect_status "$(request registered /api/v1/register "${auth[@]}" \
        --data-urlencode 'event_types=["reaction","submessage"]')" 200
    queue=$(jq -er '.queue_id | strings' "$scratch/registered.json")
    poll=(/api/v1/events "${auth[@]}" --get --data-urlencode "queue_id=$queue")

    expect_status "$(request unauthenticated "$path/reactions" --data-urlencode emoji_name=smile)" 401
    expect_status "$(request reaction_added "$path/reactions" "${auth[@]}" \
        --data-urlencode emoji_name=smile)" 200
    expect_status "$(request duplicate_reaction "$path/reactions" "${auth[@]}" \
        --data-urlencode emoji_name=smile)" 400
    jq -e '.code == "REACTION_ALREADY_EXISTS"' "$scratch/duplicate_reaction.json" >/dev/null
    expect_status "$(request reaction_event "${poll[@]}" --data-urlencode last_event_id=-1)" 200
    cursor=$(jq -er --argjson message "$message" --argjson user "$owner_id" '
        .events[] | select(.type == "reaction" and .op == "add" and .message_id == $message
        and .user_id == $user and .emoji_name == "smile" and .reaction_type == "unicode_emoji") | .id
    ' "$scratch/reaction_event.json")
    expect_status "$(request stored_reaction "$path" "${auth[@]}")" 200
    jq -e --argjson user "$owner_id" '
        .message.reactions | length == 1 and .[0].emoji_name == "smile" and .[0].user_id == $user
    ' "$scratch/stored_reaction.json" >/dev/null

    expect_status "$(request reaction_removed "$path/reactions" "${auth[@]}" --request DELETE \
        --data-urlencode emoji_name=smile)" 200
    expect_status "$(request missing_reaction "$path/reactions" "${auth[@]}" --request DELETE \
        --data-urlencode emoji_name=smile)" 400
    jq -e '.code == "REACTION_DOES_NOT_EXIST"' "$scratch/missing_reaction.json" >/dev/null
    expect_status "$(request removal_event "${poll[@]}" --data-urlencode "last_event_id=$cursor")" 200
    cursor=$(jq -er --argjson message "$message" '
        .events[] | select(.type == "reaction" and .op == "remove" and .message_id == $message) | .id
    ' "$scratch/removal_event.json")

    content='{"value":"Native submessage"}'
    expect_status "$(request submessage_created /api/v1/submessage "${auth[@]}" \
        --data-urlencode "message_id=$message" --data-urlencode msg_type=fixture \
        --data-urlencode "content=$content")" 200
    expect_status "$(request submessage_event "${poll[@]}" --data-urlencode "last_event_id=$cursor")" 200
    submessage=$(jq -er --argjson message "$message" --argjson user "$owner_id" --arg content "$content" '
        .events[] | select(.type == "submessage" and .message_id == $message and .sender_id == $user
        and .msg_type == "fixture" and .content == $content) | .submessage_id | numbers
    ' "$scratch/submessage_event.json")
    expect_status "$(request stored_submessage "$path" "${auth[@]}")" 200
    jq -e --argjson id "$submessage" --arg content "$content" '
        .message | .reactions == [] and (.submessages | length == 1 and .[0].id == $id and .[0].content == $content)
    ' "$scratch/stored_submessage.json" >/dev/null
    expect_status "$(request queue_deleted /api/v1/events "${auth[@]}" --request DELETE \
        --data-urlencode "queue_id=$queue")" 200
    echo 'Native HTTPS saved and synchronized reactions and submessages.'
    exit 0
fi

if [ "$check_mode" = organization_settings ]; then
    expect_status "$(request realm_original /api/v1/register "${auth[@]}" \
        --data-urlencode 'event_types=["realm"]')" 200
    queue=$(jq -er '.queue_id | strings' "$scratch/realm_original.json")
    old_editing=$(jq -c '.realm_allow_message_editing | booleans' "$scratch/realm_original.json")
    old_announcements=$(jq -c '.realm_send_channel_events_messages | booleans' "$scratch/realm_original.json")
    editing=$(jq -c 'not' <<< "$old_editing")
    announcements=$(jq -c 'not' <<< "$old_announcements")
    expect_status "$(request realm_updated /api/v1/realm "${auth[@]}" --request PATCH \
        --data-urlencode "allow_message_editing=$editing" \
        --data-urlencode "send_channel_events_messages=$announcements")" 200
    events=(/api/v1/events "${auth[@]}" --get --data-urlencode "queue_id=$queue")
    expect_status "$(request editing_event "${events[@]}" --data-urlencode last_event_id=-1)" 200
    jq -e --argjson editing "$editing" '
        .events[0] | .id == 0 and .type == "realm" and .op == "update_dict"
        and .property == "default" and .data.allow_message_editing == $editing
    ' "$scratch/editing_event.json" >/dev/null
    expect_status "$(request announcements_event "${events[@]}" --data-urlencode last_event_id=0)" 200
    jq -e --argjson announcements "$announcements" '
        .events[0] | .id == 1 and .type == "realm" and .op == "update"
        and .property == "send_channel_events_messages" and .value == $announcements
    ' "$scratch/announcements_event.json" >/dev/null
    expect_status "$(request changed_realm /api/v1/register "${auth[@]}" \
        --data-urlencode 'event_types=["realm"]')" 200
    changed_queue=$(jq -er --argjson editing "$editing" --argjson announcements "$announcements" '
        select(.realm_allow_message_editing == $editing and .realm_send_channel_events_messages == $announcements)
        | .queue_id | strings
    ' "$scratch/changed_realm.json")
    expect_status "$(request realm_restored /api/v1/realm "${auth[@]}" --request PATCH \
        --data-urlencode "allow_message_editing=$old_editing" \
        --data-urlencode "send_channel_events_messages=$old_announcements")" 200
    for target_queue in "$queue" "$changed_queue"; do
        expect_status "$(request realm_queue_deleted /api/v1/events "${auth[@]}" --request DELETE \
            --data-urlencode "queue_id=$target_queue")" 200
    done
    echo 'Native organization settings were saved and synchronized over HTTPS.'
    exit 0
fi

if [ "$check_mode" = channel_join ]; then
    owner_id=$(jq -er '.user_id | numbers' "$scratch/credentials.json")
    expect_status "$(request created_channel /api/v1/channels/create "${auth[@]}" \
        --data-urlencode 'name=Native join fixture' --data-urlencode 'subscribers=[]')" 200
    channel=$(jq -er '.id | numbers' "$scratch/created_channel.json")
    expect_status "$(request channel_lookup /api/v1/get_stream_id "${auth[@]}" --get \
        --data-urlencode 'stream= Native Join FIXTURE ')" 200
    jq -e --argjson channel "$channel" '.stream_id == $channel' "$scratch/channel_lookup.json" >/dev/null
    expect_status "$(request empty_channel_queue /api/v1/register "${auth[@]}" \
        --data-urlencode 'event_types=["subscription"]')" 200
    queue=$(jq -er --argjson channel "$channel" '
        select(any(.never_subscribed[]; .stream_id == $channel) and all(.subscriptions[]; .stream_id != $channel))
        | .queue_id | strings
    ' "$scratch/empty_channel_queue.json")
    expect_status "$(request joined /api/v1/users/me/subscriptions "${auth[@]}" \
        --data-urlencode 'subscriptions=[{"name":"Native join fixture"}]')" 200
    jq -e --arg owner "$owner_id" '.subscribed[$owner] == ["Native join fixture"]' "$scratch/joined.json" >/dev/null
    expect_status "$(request joined_event /api/v1/events "${auth[@]}" --get \
        --data-urlencode "queue_id=$queue" --data-urlencode last_event_id=-1)" 200
    jq -e --argjson channel "$channel" '
        .events[0] | .id == 0 and .type == "subscription" and .op == "add"
        and .subscriptions[0].stream_id == $channel and .subscriptions[0].name == "Native join fixture"
    ' "$scratch/joined_event.json" >/dev/null
    expect_status "$(request joined_again /api/v1/users/me/subscriptions "${auth[@]}" \
        --data-urlencode 'subscriptions=[{"name":"Native join fixture"}]')" 200
    jq -e --arg owner "$owner_id" '.already_subscribed[$owner] == ["Native join fixture"] and .subscribed == {}' \
        "$scratch/joined_again.json" >/dev/null
    expect_status "$(request channel_info "/api/v1/streams/$channel" "${auth[@]}")" 200
    jq -e '.stream.subscriber_count == 1' "$scratch/channel_info.json" >/dev/null
    expect_status "$(request joined_status "/api/v1/users/$owner_id/subscriptions/$channel" "${auth[@]}")" 200
    jq -e '.is_subscribed == true' "$scratch/joined_status.json" >/dev/null
    expect_status "$(request joined_channels "/api/v1/users/$owner_id/channels" "${auth[@]}")" 200
    jq -e --argjson channel "$channel" '.subscribed_channel_ids | index($channel) != null' \
        "$scratch/joined_channels.json" >/dev/null
    expect_status "$(request joined_members "/api/v1/streams/$channel/members" "${auth[@]}")" 200
    jq -e --argjson owner "$owner_id" '.subscribers == [$owner]' "$scratch/joined_members.json" >/dev/null
    expect_status "$(request joined_queue_deleted /api/v1/events "${auth[@]}" --request DELETE \
        --data-urlencode "queue_id=$queue")" 200
    echo 'Native public channel joining updated the subscription once and published its event over HTTPS.'
    exit 0
fi

if [ "$check_mode" = channel_leave ]; then
    name="Native leave fixture ${scratch##*.}"
    join=$(jq -cn --arg name "$name" '[{name: $name}]')
    leave=$(jq -cn --arg name "$name" '[$name]')
    expect_status "$(request leave_channel /api/v1/channels/create "${auth[@]}" \
        --data-urlencode "name=$name" --data-urlencode 'subscribers=[]')" 200
    channel=$(jq -er '.id | numbers' "$scratch/leave_channel.json")
    expect_status "$(request leave_joined /api/v1/users/me/subscriptions "${auth[@]}" \
        --data-urlencode "subscriptions=$join")" 200
    expect_status "$(request leave_sent /api/v1/messages "${auth[@]}" \
        --data-urlencode type=stream --data-urlencode "to=$channel" --data-urlencode 'topic=Leaving a channel' \
        --data-urlencode 'content=Unread message before leaving' --data-urlencode read_by_sender=false)" 200
    message=$(jq -er '.id | numbers' "$scratch/leave_sent.json")
    expect_status "$(request leave_unread "/api/v1/messages/$message" "${auth[@]}")" 200
    jq -e '.message.flags | index("read") == null' "$scratch/leave_unread.json" >/dev/null
    expect_status "$(request leave_registered /api/v1/register "${auth[@]}" \
        --data-urlencode 'event_types=["subscription","update_message_flags"]')" 200
    queue=$(jq -er '.queue_id | strings' "$scratch/leave_registered.json")
    expect_status "$(request left /api/v1/users/me/subscriptions "${auth[@]}" --request DELETE \
        --data-urlencode "subscriptions=$leave")" 200
    jq -e --arg name "$name" '.removed == [$name] and .not_removed == []' "$scratch/left.json" >/dev/null
    poll=(/api/v1/events "${auth[@]}" --get --data-urlencode "queue_id=$queue")
    expect_status "$(request leave_event "${poll[@]}" --data-urlencode last_event_id=-1)" 200
    jq -e --argjson channel "$channel" '
        .events[0] | .id == 0 and .type == "subscription" and .op == "remove"
        and .subscriptions[0].stream_id == $channel
    ' "$scratch/leave_event.json" >/dev/null
    expect_status "$(request leave_read_event "${poll[@]}" --data-urlencode last_event_id=0)" 200
    jq -e --argjson message "$message" '
        any(.events[]; .type == "update_message_flags" and .op == "add"
            and .flag == "read" and .all == false and .messages == [$message])
    ' "$scratch/leave_read_event.json" >/dev/null
    expect_status "$(request leave_read "/api/v1/messages/$message" "${auth[@]}")" 200
    jq -e '.message.flags | index("read") != null' "$scratch/leave_read.json" >/dev/null
    expect_status "$(request left_again /api/v1/users/me/subscriptions "${auth[@]}" --request DELETE \
        --data-urlencode "subscriptions=$leave")" 200
    jq -e --arg name "$name" '.removed == [] and .not_removed == [$name]' "$scratch/left_again.json" >/dev/null
    expect_status "$(request left_channel "/api/v1/streams/$channel" "${auth[@]}")" 200
    jq -e '.stream.subscriber_count == 0' "$scratch/left_channel.json" >/dev/null
    owner_id=$(jq -er '.user_id | numbers' "$scratch/credentials.json")
    expect_status "$(request left_status "/api/v1/users/$owner_id/subscriptions/$channel" "${auth[@]}")" 200
    jq -e '.is_subscribed == false' "$scratch/left_status.json" >/dev/null
    expect_status "$(request leave_queue_deleted /api/v1/events "${auth[@]}" --request DELETE \
        --data-urlencode "queue_id=$queue")" 200
    echo 'Native channel leaving published the subscription update and marked unread messages as read.'
    exit 0
fi

if [ "$check_mode" = channel_lifecycle ]; then
    expect_status "$(request modern_stream_queue /api/v1/register "${auth[@]}" \
        --data-urlencode 'event_types=["stream"]' \
        --data-urlencode 'client_capabilities={"archived_channels":true}')" 200
    expect_status "$(request legacy_stream_queue /api/v1/register "${auth[@]}" \
        --data-urlencode 'event_types=["stream"]')" 200
    modern=$(jq -er '.queue_id | strings' "$scratch/modern_stream_queue.json")
    legacy=$(jq -er '.queue_id | strings' "$scratch/legacy_stream_queue.json")
    expect_status "$(request channel_created /api/v1/channels/create "${auth[@]}" \
        --data-urlencode 'name=Native lifecycle channel' \
        --data-urlencode 'description=Initial channel description' \
        --data-urlencode 'subscribers=[]' --data-urlencode announce=false)" 200
    channel=$(jq -er '.id | numbers' "$scratch/channel_created.json")
    original_events=(/api/v1/events "${auth[@]}" --get)
    for queue in "$modern" "$legacy"; do
        expect_status "$(request stream_created "${original_events[@]}" \
            --data-urlencode "queue_id=$queue" --data-urlencode last_event_id=-1)" 200
        jq -e --argjson channel "$channel" '
            .events[0] | .id == 0 and .type == "stream" and .op == "create"
            and .streams[0].stream_id == $channel and .streams[0].name == "Native lifecycle channel"
            and (has("for_unarchiving") | not)
        ' "$scratch/stream_created.json" >/dev/null
    done
    stream_path="/api/v1/streams/$channel"
    expect_status "$(request stream_edited "$stream_path" "${auth[@]}" --request PATCH \
        --data-urlencode 'description=Edited channel description')" 200
    for queue in "$modern" "$legacy"; do
        expect_status "$(request stream_edited_event "${original_events[@]}" \
            --data-urlencode "queue_id=$queue" --data-urlencode last_event_id=0)" 200
        jq -e --argjson channel "$channel" '
            .events[0] | .id == 1 and .op == "update" and .stream_id == $channel
            and .property == "description" and .value == "Edited channel description"
        ' "$scratch/stream_edited_event.json" >/dev/null
    done
    expect_status "$(request stream_details "$stream_path" "${auth[@]}")" 200
    jq -e '.stream.description == "Edited channel description" and .stream.is_archived == false' \
        "$scratch/stream_details.json" >/dev/null
    expect_status "$(request stream_archived "$stream_path" "${auth[@]}" --request DELETE)" 200
    expect_status "$(request stream_archive_modern "${original_events[@]}" \
        --data-urlencode "queue_id=$modern" --data-urlencode last_event_id=1)" 200
    jq -e --argjson channel "$channel" '.events == [{
        id: 2, type: "stream", op: "update", property: "is_archived", stream_id: $channel,
        name: "Native lifecycle channel", value: true
    }]' "$scratch/stream_archive_modern.json" >/dev/null
    expect_status "$(request stream_archive_legacy "${original_events[@]}" \
        --data-urlencode "queue_id=$legacy" --data-urlencode last_event_id=1)" 200
    jq -e --argjson channel "$channel" '.events == [{
        id: 2, type: "stream", op: "delete", streams: [{stream_id: $channel}], stream_ids: [$channel]
    }]' "$scratch/stream_archive_legacy.json" >/dev/null
    expect_status "$(request stream_archived_details "$stream_path" "${auth[@]}")" 200
    jq -e '.stream.is_archived == true' "$scratch/stream_archived_details.json" >/dev/null
    for queue in "$modern" "$legacy"; do
        expect_status "$(request channel_lifecycle_queue_deleted /api/v1/events "${auth[@]}" \
            --request DELETE --data-urlencode "queue_id=$queue")" 200
    done
    echo 'Native channel creation, description changes, archive and live client compatibility passed over HTTPS.'
    exit 0
fi

if [ "$check_mode" = channel_icon ]; then
    png=${6:?Pass a PNG file}
    member_auth=${7:?Pass the disposable member auth file}
    jpeg=${8:?Pass a JPEG file}
    expect_status "$(request icon_channel /api/v1/channels/create "${auth[@]}" \
        --data-urlencode 'name=Native icon fixture' --data-urlencode invite_only=true \
        --data-urlencode 'subscribers=[]')" 200
    channel=$(jq -er '.id | numbers' "$scratch/icon_channel.json")
    path="/api/v1/streams/$channel/icon"
    expect_status "$(request icon_queue /api/v1/register "${auth[@]}" \
        --data-urlencode 'event_types=["stream"]' --data-urlencode 'fetch_event_types=[]')" 200
    queue=$(jq -er '.queue_id | strings' "$scratch/icon_queue.json")
    poll=(/api/v1/events "${auth[@]}" --get --data-urlencode "queue_id=$queue")

    expect_status "$(request icon_uploaded "$path" "${auth[@]}" \
        --form "file=@$png;type=image/png")" 200
    png_icon=$(jq -er --arg channel "$channel" '
        .icon_url | select(startswith("/json/streams/" + $channel + "/icon?v="))
    ' "$scratch/icon_uploaded.json")
    expect_status "$(request icon_event "${poll[@]}" --data-urlencode last_event_id=-1)" 200
    jq -e --arg icon "$png_icon" --argjson channel "$channel" '
        .events[0] | .id == 0 and .type == "stream" and .op == "update"
        and .stream_id == $channel and .property == "icon_url" and .value == $icon
    ' "$scratch/icon_event.json" >/dev/null
    expect_status "$(request png_icon "/api/v1${png_icon#/json}" "${auth[@]}")" 200
    grep -qi '^content-type: image/png' "$scratch/headers"
    file -b "$scratch/png_icon.json" | grep -q '100 x 100'

    expect_status "$(request jpeg_icon_uploaded "$path" "${auth[@]}" \
        --form "file=@$jpeg;type=image/jpeg")" 200
    icon=$(jq -er --arg channel "$channel" --arg old "$png_icon" '
        .icon_url | select(startswith("/json/streams/" + $channel + "/icon?v=") and . != $old)
    ' "$scratch/jpeg_icon_uploaded.json")
    api_icon="/api/v1${icon#/json}"
    expect_status "$(request jpeg_icon_event "${poll[@]}" --data-urlencode last_event_id=0)" 200
    jq -e --arg icon "$icon" --argjson channel "$channel" '
        .events[0] | .id == 1 and .type == "stream" and .op == "update"
        and .stream_id == $channel and .property == "icon_url" and .value == $icon
    ' "$scratch/jpeg_icon_event.json" >/dev/null
    expect_status "$(request replaced_icon "/api/v1${png_icon#/json}" "${auth[@]}")" 404
    expect_status "$(request found_icon "$api_icon" "${auth[@]}")" 200
    grep -qi '^content-type: image/png' "$scratch/headers"
    file -b "$scratch/found_icon.json" | grep -q '100 x 100'
    expect_status "$(request hidden_icon "$api_icon" --config "$member_auth")" 400
    expect_status "$(request unversioned_icon "$path" "${auth[@]}")" 200
    cmp "$scratch/found_icon.json" "$scratch/unversioned_icon.json"
    expect_status "$(request icon_details "/api/v1/streams/$channel" "${auth[@]}")" 200
    jq -e --arg icon "$icon" '.stream.icon_url == $icon' "$scratch/icon_details.json" >/dev/null

    expect_status "$(request icon_deleted "$path" "${auth[@]}" --request DELETE)" 200
    expect_status "$(request icon_deleted_event "${poll[@]}" --data-urlencode last_event_id=1)" 200
    jq -e --argjson channel "$channel" '
        .events[0] | .id == 2 and .type == "stream" and .op == "update"
        and .stream_id == $channel and .property == "icon_url" and .value == null
    ' "$scratch/icon_deleted_event.json" >/dev/null
    expect_status "$(request deleted_icon "$api_icon" "${auth[@]}")" 404
    expect_status "$(request icon_queue_deleted /api/v1/events "${auth[@]}" --request DELETE \
        --data-urlencode "queue_id=$queue")" 200
    echo 'Native HTTPS uploaded PNG and JPEG channel icons, checked private access and synchronized changes.'
    exit 0
fi

if [ "$check_mode" = channel_edit ]; then
    channel=${6:?Pass a disposable public channel ID}
    expect_status "$(request edit_queue /api/v1/register "${auth[@]}" \
        --data-urlencode 'event_types=["update_message"]')" 200
    queue=$(jq -er '.queue_id | strings' "$scratch/edit_queue.json")
    original='Original native channel message'
    changed='Updated native channel message'
    expect_status "$(request channel_sent /api/v1/messages "${auth[@]}" \
        --data-urlencode type=stream --data-urlencode "to=$channel" \
        --data-urlencode 'topic=Native channel edit' --data-urlencode "content=$original" \
        --data-urlencode read_by_sender=true)" 200
    message=$(jq -er '.id | numbers' "$scratch/channel_sent.json")
    old_hash=$(printf '%s' "$original" | sha256sum | cut -d' ' -f1)
    expect_status "$(request channel_edited "/api/v1/messages/$message" "${auth[@]}" --request PATCH \
        --data-urlencode "content=$changed" --data-urlencode "prev_content_sha256=$old_hash")" 200
    expect_status "$(request channel_edit_event /api/v1/events "${auth[@]}" --get \
        --data-urlencode "queue_id=$queue" --data-urlencode last_event_id=-1)" 200
    jq -e --argjson message "$message" --argjson channel "$channel" \
        --arg orig "$original" --arg updated "$changed" '
        .events[0] | .id == 0 and .type == "update_message" and .message_ids == [$message]
        and .stream_id == $channel and .stream_name == "general" and .orig_content == $orig
        and .content == $updated and .rendered_content == ("<p>" + $updated + "</p>")
        and ((.flags | index("read")) != null)
    ' "$scratch/channel_edit_event.json" >/dev/null
    expect_status "$(request stale_channel_edit "/api/v1/messages/$message" "${auth[@]}" \
        --request PATCH --data-urlencode "content=$original" \
        --data-urlencode "prev_content_sha256=$old_hash")" 400
    jq -e --arg msg "'prev_content_sha256' value does not match the expected value." '
        . == {result: "error", msg: $msg, code: "EXPECTATION_MISMATCH", field_name: "prev_content_sha256"}
    ' "$scratch/stale_channel_edit.json" >/dev/null
    expect_status "$(request channel_edit_fetch "/api/v1/messages/$message?apply_markdown=false" "${auth[@]}")" 200
    jq -e --arg content "$changed" '.message.content == $content' "$scratch/channel_edit_fetch.json" >/dev/null
    expect_status "$(request stale_channel_edit_events /api/v1/events "${auth[@]}" --get \
        --data-urlencode "queue_id=$queue" --data-urlencode last_event_id=0 \
        --data-urlencode dont_block=true)" 200
    jq -e '.events == []' "$scratch/stale_channel_edit_events.json" >/dev/null
    expect_status "$(request channel_edit_queue_deleted /api/v1/events "${auth[@]}" --request DELETE \
        --data-urlencode "queue_id=$queue")" 200
    echo 'Native API clients received the channel edit and the stale edit was rejected without an event.'
    exit 0
fi

if [ "$check_mode" = attachments ]; then
    printf 'Native attachment fixture\n' >"$scratch/native-attachment.txt"
    expect_status "$(request attachment_uploaded /api/v1/user_uploads "${auth[@]}" \
        --form "file=@$scratch/native-attachment.txt;type=text/plain")" 200
    path=$(jq -er '.url | select(startswith("/user_uploads/"))' "$scratch/attachment_uploaded.json")
    expect_status "$(request raw_without_auth "$path")" 401
    expect_status "$(request non_image_thumbnail "/api/v1/thumbnail/status/${path#/user_uploads/}" \
        "${auth[@]}")" 400
    jq -e '.msg == "Invalid attachment"' "$scratch/non_image_thumbnail.json" >/dev/null
    expect_status "$(request temporary_url "/api/v1$path" "${auth[@]}")" 200
    signed=$(jq -er '.url | select(test("^/user_uploads/temporary/[0-9A-F]+/native-attachment.txt$"))' \
        "$scratch/temporary_url.json")
    expect_status "$(request downloaded "$signed")" 200
    cmp "$scratch/native-attachment.txt" "$scratch/downloaded.json"
    expect_status "$(request partial "$signed" --range 0-5)" 206
    test "$(cat "$scratch/partial.json")" = Native
    expect_status "$(request wrong_filename "${signed%/*}/wrong-filename.txt")" 404
    # A 1×1 RGB PNG exercises metadata extraction in the listener image.
    printf '%s' 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGNQCSgAAAGAAOWZgYpRAAAAAElFTkSuQmCC' | base64 --decode >"$scratch/native-attachment.png"
    expect_status "$(request image_uploaded /api/v1/user_uploads "${auth[@]}" \
        --form "file=@$scratch/native-attachment.png;type=image/png")" 200
    path=$(jq -er '.url | select(startswith("/user_uploads/"))' "$scratch/image_uploaded.json")
    expect_status "$(request image_thumbnail "/api/v1/thumbnail/status/${path#/user_uploads/}" \
        "${auth[@]}")" 200
    jq -e '.has_thumbnail | type == "boolean"' "$scratch/image_thumbnail.json" >/dev/null
    expect_status "$(request temporary_image_url "/api/v1$path" "${auth[@]}")" 200
    signed=$(jq -er '.url | select(endswith("/native-attachment.png"))' "$scratch/temporary_image_url.json")
    expect_status "$(request downloaded_image "$signed")" 200
    cmp "$scratch/native-attachment.png" "$scratch/downloaded_image.json"
    expect_status "$(request listed_attachments /api/v1/attachments "${auth[@]}")" 200
    jq -e '(.upload_space_used | numbers) > 0
        and any(.attachments[]; .name == "native-attachment.txt" and .message_ids == [])
        and any(.attachments[]; .name == "native-attachment.png" and .message_ids == [])
    ' "$scratch/listed_attachments.json" >/dev/null
    echo 'Native upload, temporary download authorization and partial HTTPS transfer passed.'
    exit 0
fi

if [[ "$check_mode" = thumbnail_gif || "$check_mode" = thumbnail_webp || "$check_mode" = thumbnail_tiff
      || "$check_mode" = thumbnail_avif || "$check_mode" = thumbnail_heic ]]; then
    source=${6:?Pass an image fixture}
    extension=${check_mode#thumbnail_}
    filename=${7:-native-animated.$extension}
    expect_status "$(request animation_uploaded /api/v1/user_uploads "${auth[@]}" \
        --form "file=@$source;filename=$filename;type=image/$extension")" 200
    path=$(jq -er '.url | select(startswith("/user_uploads/"))' "$scratch/animation_uploaded.json")
    for _ in {1..30}; do
        expect_status "$(request animation_thumbnail "/api/v1/thumbnail/status/${path#/user_uploads/}" \
            "${auth[@]}")" 200
        if jq -e '.has_thumbnail == true' "$scratch/animation_thumbnail.json" >/dev/null; then
            printf '%s\n' "${path#/user_uploads/}"
            exit 0
        fi
        sleep 1
    done
    echo 'Image thumbnails did not become ready.' >&2
    exit 1
fi

if [ "$check_mode" = thumbnail_jpeg ]; then
    jpeg=${6:?Pass a JPEG image fixture}
    filename=${7:-${jpeg##*/}}
    expect_status "$(request jpeg_uploaded /api/v1/user_uploads "${auth[@]}" \
        --form "file=@$jpeg;filename=$filename;type=image/jpeg")" 200
    path=$(jq -er '.url | select(startswith("/user_uploads/"))' "$scratch/jpeg_uploaded.json")
    for _ in {1..30}; do
        expect_status "$(request jpeg_thumbnail "/api/v1/thumbnail/status/${path#/user_uploads/}" \
            "${auth[@]}")" 200
        if jq -e '.has_thumbnail == true' "$scratch/jpeg_thumbnail.json" >/dev/null; then
            echo 'Native worker generated a WebP thumbnail for a JPEG upload.'
            exit 0
        fi
        sleep 1
    done
    echo 'JPEG thumbnail did not become ready.' >&2
    exit 1
fi

if [ "$check_mode" = thumbnail_message_create ]; then
    path=${6:?Pass a disposable image attachment path}
    channel=${7:?Pass a channel ID}
    content=$(printf '![Inline](/user_uploads/%s)\n\n[Linked](/user_uploads/%s)' "$path" "$path")
    expect_status "$(request thumbnail_message /api/v1/messages "${auth[@]}" \
        --data-urlencode type=channel --data-urlencode "to=$channel" \
        --data-urlencode 'topic=Native thumbnail preview' --data-urlencode "content=$content")" 200
    jq -er '.id | numbers' "$scratch/thumbnail_message.json"
    exit 0
fi

if [[ "$check_mode" = thumbnail_message || "$check_mode" = thumbnail_corrupt ]]; then
    path=${6:?Pass a disposable pending thumbnail path}
    message=${7:?Pass the message containing the placeholders}
    content=$(printf '![Inline](/user_uploads/%s)\n\n[Linked](/user_uploads/%s)' "$path" "$path")
    expect_status "$(request thumbnail_registration /api/v1/register "${auth[@]}" \
        --data-urlencode 'event_types=["update_message"]' --data-urlencode 'fetch_event_types=[]')" 200
    queue=$(jq -er '.queue_id | strings' "$scratch/thumbnail_registration.json")
    expect_status "$(request thumbnail_preview /api/v1/messages/render "${auth[@]}" \
        --data-urlencode "content=$content")" 200
    jq -e '.rendered | contains("image-loading-placeholder")' "$scratch/thumbnail_preview.json" >/dev/null
    variant="/user_uploads/thumbnail/$path/840x560.webp"
    expected_render="$variant"
    if [ "$check_mode" = thumbnail_corrupt ]; then
        expected_render="href=\"/user_uploads/$path\""
    fi
    event_received=
    for _ in {1..30}; do
        expect_status "$(request thumbnail_event /api/v1/events "${auth[@]}" --get \
            --data-urlencode "queue_id=$queue" --data-urlencode last_event_id=-1 \
            --data-urlencode dont_block=true)" 200
        if jq -e --argjson message "$message" --arg content "$content" --arg expected "$expected_render" '
            any(.events[]; .type == "update_message" and .message_id == $message
                and .rendering_only == true and .user_id == null and .content == $content
                and (.rendered_content | contains($expected))
                and (.rendered_content | contains("image-loading-placeholder") | not))
        ' "$scratch/thumbnail_event.json" >/dev/null; then
            event_received=1
            break
        fi
        sleep 1
    done
    test "$event_received" = 1
    expect_status "$(request thumbnail_message_fetch "/api/v1/messages/$message" "${auth[@]}")" 200
    jq -e --arg expected "$expected_render" '
        .message.content | contains($expected) and (contains("image-loading-placeholder") | not)
    ' "$scratch/thumbnail_message_fetch.json" >/dev/null
    if [ "$check_mode" = thumbnail_corrupt ]; then
        echo 'Native worker removed corrupt image placeholders and kept the attachment link.'
    else
        echo 'Native worker replaced message placeholders and delivered a rendering-only event.'
    fi
    exit 0
fi

if [ "$check_mode" = thumbnail_message_native ]; then
    path=${6:?Pass a disposable pending thumbnail path}
    channel=${7:?Pass a channel ID}
    content=$(printf '![Inline](/user_uploads/%s)\n\n[Linked](/user_uploads/%s)' "$path" "$path")
    expect_status "$(request native_preview_registration /api/v1/register "${auth[@]}" \
        --data-urlencode 'event_types=["update_message"]' --data-urlencode 'fetch_event_types=[]')" 200
    queue=$(jq -er '.queue_id | strings' "$scratch/native_preview_registration.json")
    expect_status "$(request native_preview_sent /api/v1/messages "${auth[@]}" \
        --data-urlencode type=channel --data-urlencode "to=$channel" \
        --data-urlencode 'topic=Native image attachment' --data-urlencode "content=$content")" 200
    message=$(jq -er '.id | numbers' "$scratch/native_preview_sent.json")
    suffix=${8:-}
    transcoded=${9:-}
    variant="/user_uploads/thumbnail/$path/840x560$suffix.webp"
    event_received=
    for _ in {1..30}; do
        expect_status "$(request native_preview_event /api/v1/events "${auth[@]}" --get \
            --data-urlencode "queue_id=$queue" --data-urlencode last_event_id=-1 \
            --data-urlencode dont_block=true)" 200
        if jq -e --argjson message "$message" --arg content "$content" --arg variant "$variant" '
            any(.events[]; .type == "update_message" and .message_id == $message and .user_id == null
                and .rendering_only == true and .content == $content
                and (.rendered_content | split($variant) | length == 3))
        ' "$scratch/native_preview_event.json" >/dev/null; then
            event_received=1
            break
        fi
        sleep 1
    done
    test "$event_received" = 1
    expect_status "$(request native_preview_fetch "/api/v1/messages/$message" "${auth[@]}")" 200
    jq -e --arg variant "$variant" --arg suffix "$suffix" --arg transcoded "$transcoded" '
        .message.content | (split($variant) | length == 3)
        and (contains("image-loading-placeholder") | not)
        and ($suffix != "-anim" or (split("data-animated=\"true\"") | length == 3))
        and ($transcoded == "" or (split("data-transcoded-image=\"" + $transcoded + "\"") | length == 3))
    ' "$scratch/native_preview_fetch.json" >/dev/null
    expect_status "$(request native_preview_queue_deleted /api/v1/events "${auth[@]}" --request DELETE \
        --data-urlencode "queue_id=$queue")" 200
    printf '%s\n' "$message"
    exit 0
fi

if [ "$check_mode" = thumbnail_edit_native ]; then
    path=${6:?Pass a disposable pending thumbnail path}
    message=${7:?Pass an editable message with the image attached}
    content=$(printf '![Edited inline](/user_uploads/%s)\n\n[Edited link](/user_uploads/%s)' "$path" "$path")
    expect_status "$(request edited_preview_registration /api/v1/register "${auth[@]}" \
        --data-urlencode 'event_types=["update_message"]' --data-urlencode 'fetch_event_types=[]')" 200
    queue=$(jq -er '.queue_id | strings' "$scratch/edited_preview_registration.json")
    expect_status "$(request edited_preview_saved "/api/v1/messages/$message" "${auth[@]}" \
        --request PATCH --data-urlencode "content=$content")" 200
    variant="/user_uploads/thumbnail/$path/840x560.webp"
    event_received=
    for _ in {1..30}; do
        expect_status "$(request edited_preview_event /api/v1/events "${auth[@]}" --get \
            --data-urlencode "queue_id=$queue" --data-urlencode last_event_id=-1 \
            --data-urlencode dont_block=true)" 200
        if jq -e --argjson message "$message" --arg content "$content" --arg variant "$variant" '
            any(.events[]; .type == "update_message" and .message_id == $message
                and .rendering_only == false and .content == $content)
            and any(.events[]; .type == "update_message" and .message_id == $message
                and .rendering_only == true and .content == $content
                and (.rendered_content | split($variant) | length == 3))
        ' "$scratch/edited_preview_event.json" >/dev/null; then
            event_received=1
            break
        fi
        sleep 1
    done
    test "$event_received" = 1
    expect_status "$(request edited_preview_fetch "/api/v1/messages/$message" "${auth[@]}")" 200
    jq -e --arg variant "$variant" '
        .message.content | contains("Edited inline") and (split($variant) | length == 3)
    ' "$scratch/edited_preview_fetch.json" >/dev/null
    expect_status "$(request edited_preview_queue_deleted /api/v1/events "${auth[@]}" --request DELETE \
        --data-urlencode "queue_id=$queue")" 200
    echo 'Native message editing preserved the attachment and refreshed its previews.'
    exit 0
fi

if [ "$check_mode" = thumbnail_ready ]; then
    path="/api/v1/thumbnail/status/${6:?Pass a disposable image attachment path}"
    member_auth=${7:?Pass the disposable member auth file}
    expect_status "$(request thumbnail_without_auth "$path")" 401
    expect_status "$(request ready_thumbnail "$path" "${auth[@]}")" 200
    jq -e '.has_thumbnail == true' "$scratch/ready_thumbnail.json" >/dev/null
    expect_status "$(request head_thumbnail "$path" "${auth[@]}" --head)" 200
    expect_status "$(request hidden_thumbnail "$path" --config "$member_auth")" 400
    expect_status "$(request missing_thumbnail "${path%/*}/unuploaded.png" "${auth[@]}")" 400
    jq -e '.msg == "Invalid attachment"' "$scratch/hidden_thumbnail.json" >/dev/null
    cmp "$scratch/hidden_thumbnail.json" "$scratch/missing_thumbnail.json"
    echo 'Native HTTPS reported stored thumbnail readiness and protected private attachment metadata.'
    exit 0
fi

if [ "$check_mode" = delete_attachment ]; then
    attachment=${6:?Pass a disposable unclaimed attachment ID}
    expect_status "$(request attachment_deleted "/api/v1/attachments/$attachment" "${auth[@]}" --request DELETE)" 200
    jq -e '.result == "success"' "$scratch/attachment_deleted.json" >/dev/null
    exit 0
fi

if [ "$check_mode" = system_bot_dm ]; then
    bot=${6:?Pass a disposable system bot ID}
    greeting=${7:?Pass the disposable system bot message ID}
    expect_status "$(request system_dm /api/v1/messages "${auth[@]}" --get \
        --data-urlencode anchor=first_unread --data-urlencode num_before=60 \
        --data-urlencode num_after=150 --data-urlencode allow_empty_topic_name=true \
        --data-urlencode "narrow=[{\"operator\":\"dm\",\"operand\":[$bot],\"negated\":false}]")" 200
    jq -e --argjson bot "$bot" --argjson greeting "$greeting" '
        .anchor == $greeting and any(.messages[]; .id == $greeting and .sender_id == $bot
            and .type == "private" and .content == "<p>Native system bot greeting</p>")
    ' "$scratch/system_dm.json" >/dev/null
    expect_status "$(request system_message "/api/v1/messages/$greeting" "${auth[@]}")" 200
    jq -e --argjson bot "$bot" --argjson greeting "$greeting" '
        .message | .id == $greeting and .sender_id == $bot and .sender_realm_str == "zulipinternal"
    ' "$scratch/system_message.json" >/dev/null
    echo 'Native message history opened the welcome bot conversation and included its unread message.'
    exit 0
fi

if [ "$check_mode" = group_membership ]; then
    owner_id=$(jq -er '.user_id | numbers' "$scratch/credentials.json")
    expect_status "$(request membership_parent /api/v1/user_groups/create "${auth[@]}" \
        --data-urlencode 'name=Native parent group' --data-urlencode 'description=Membership fixture' \
        --data-urlencode "members=[$owner_id]")" 200
    parent=$(jq -er '.group_id | numbers' "$scratch/membership_parent.json")
    expect_status "$(request membership_child /api/v1/user_groups/create "${auth[@]}" \
        --data-urlencode 'name=Native nested group' --data-urlencode 'description=Subgroup fixture' \
        --data-urlencode "members=[$owner_id]")" 200
    child=$(jq -er '.group_id | numbers' "$scratch/membership_child.json")
    expect_status "$(request membership_queue /api/v1/register "${auth[@]}" \
        --data-urlencode 'event_types=["user_group"]')" 200
    queue=$(jq -er '.queue_id | strings' "$scratch/membership_queue.json")
    events=(/api/v1/events "${auth[@]}" --get --data-urlencode "queue_id=$queue")
    members="/api/v1/user_groups/$parent/members"
    subgroups="/api/v1/user_groups/$parent/subgroups"
    expect_status "$(request member_removed "$members" "${auth[@]}" \
        --data-urlencode "delete=[$owner_id]")" 200
    expect_status "$(request member_removed_event "${events[@]}" --data-urlencode last_event_id=-1)" 200
    jq -e --argjson parent "$parent" --argjson owner "$owner_id" '.events == [
        {id: 0, type: "user_group", op: "remove_members", group_id: $parent, user_ids: [$owner]}
    ]' "$scratch/member_removed_event.json" >/dev/null
    expect_status "$(request subgroup_added "$subgroups" "${auth[@]}" \
        --data-urlencode "add=[$child]")" 200
    expect_status "$(request subgroup_added_event "${events[@]}" --data-urlencode last_event_id=0)" 200
    jq -e --argjson parent "$parent" --argjson child "$child" '.events == [
        {id: 1, type: "user_group", op: "add_subgroups", group_id: $parent, direct_subgroup_ids: [$child]}
    ]' "$scratch/subgroup_added_event.json" >/dev/null
    expect_status "$(request direct_subgroups "$subgroups?direct_subgroup_only=true" "${auth[@]}")" 200
    jq -e --argjson child "$child" '.subgroups == [$child]' "$scratch/direct_subgroups.json" >/dev/null
    expect_status "$(request direct_members "$members?direct_member_only=true" "${auth[@]}")" 200
    jq -e '.members == []' "$scratch/direct_members.json" >/dev/null
    expect_status "$(request nested_members "$members" "${auth[@]}")" 200
    jq -e --argjson owner "$owner_id" '.members == [$owner]' "$scratch/nested_members.json" >/dev/null
    expect_status "$(request nested_membership "$members/$owner_id" "${auth[@]}")" 200
    jq -e '.is_user_group_member == true' "$scratch/nested_membership.json" >/dev/null
    expect_status "$(request direct_membership "$members/$owner_id?direct_member_only=true" "${auth[@]}")" 200
    jq -e '.is_user_group_member == false' "$scratch/direct_membership.json" >/dev/null
    expect_status "$(request subgroup_removed "$subgroups" "${auth[@]}" \
        --data-urlencode "delete=[$child]")" 200
    expect_status "$(request subgroup_removed_event "${events[@]}" --data-urlencode last_event_id=1)" 200
    jq -e --argjson parent "$parent" --argjson child "$child" '.events == [
        {id: 2, type: "user_group", op: "remove_subgroups", group_id: $parent, direct_subgroup_ids: [$child]}
    ]' "$scratch/subgroup_removed_event.json" >/dev/null
    expect_status "$(request member_joined "$members" "${auth[@]}" \
        --data-urlencode "add=[$owner_id]")" 200
    expect_status "$(request member_joined_event "${events[@]}" --data-urlencode last_event_id=2)" 200
    jq -e --argjson parent "$parent" --argjson owner "$owner_id" '.events == [
        {id: 3, type: "user_group", op: "add_members", group_id: $parent, user_ids: [$owner]}
    ]' "$scratch/member_joined_event.json" >/dev/null
    expect_status "$(request membership_queue_deleted /api/v1/events "${auth[@]}" --request DELETE \
        --data-urlencode "queue_id=$queue")" 200
    echo 'Native group membership and nested subgroup changes synchronized over HTTPS.'
    exit 0
fi

if [ "$check_mode" = user_groups ]; then
    expect_status "$(request initial_groups /api/v1/register "${auth[@]}" \
        --data-urlencode 'event_types=["user_group"]' \
        --data-urlencode 'fetch_event_types=["realm_user_groups"]' \
        --data-urlencode 'client_capabilities={"include_deactivated_groups":true}')" 200
    queue=$(jq -er 'select(.realm_user_groups | type == "array") | .queue_id | strings' "$scratch/initial_groups.json")
    owner_id=$(jq -er '.user_id | numbers' "$scratch/credentials.json")
    expect_status "$(request group_created /api/v1/user_groups/create "${auth[@]}" \
        --data-urlencode 'name=Native group lifecycle' --data-urlencode 'description=Initial membership' \
        --data-urlencode "members=[$owner_id]" --data-urlencode 'subgroups=[]')" 200
    group_id=$(jq -er '.group_id | numbers' "$scratch/group_created.json")
    events=(/api/v1/events "${auth[@]}" --get --data-urlencode "queue_id=$queue")
    expect_status "$(request group_added "${events[@]}" --data-urlencode last_event_id=-1)" 200
    jq -e --argjson group "$group_id" --argjson owner "$owner_id" '
        .events[0] | .id == 0 and .type == "user_group" and .op == "add"
        and .group.id == $group and .group.members == [$owner]
        and .group.name == "Native group lifecycle"
    ' "$scratch/group_added.json" >/dev/null
    expect_status "$(request group_rename "/api/v1/user_groups/$group_id" "${auth[@]}" --request PATCH \
        --data-urlencode 'name=Native group renamed')" 200
    expect_status "$(request group_rename_event "${events[@]}" --data-urlencode last_event_id=0)" 200
    jq -e --argjson group "$group_id" '
        .events[0] | .id == 1 and .op == "update" and .group_id == $group and .data.name == "Native group renamed"
    ' "$scratch/group_rename_event.json" >/dev/null
    expect_status "$(request group_description "/api/v1/user_groups/$group_id" "${auth[@]}" --request PATCH \
        --data-urlencode 'description=Updated native group description')" 200
    expect_status "$(request group_description_event "${events[@]}" --data-urlencode last_event_id=1)" 200
    jq -e --argjson group "$group_id" '
        .events[0] | .id == 2 and .op == "update" and .group_id == $group
        and .data.description == "Updated native group description"
    ' "$scratch/group_description_event.json" >/dev/null
    expect_status "$(request group_deactivated "/api/v1/user_groups/$group_id/deactivate" "${auth[@]}" --request POST)" 200
    expect_status "$(request group_deactivated_event "${events[@]}" --data-urlencode last_event_id=2)" 200
    jq -e --argjson group "$group_id" '
        .events[0] | .id == 3 and .op == "update" and .group_id == $group and .data.deactivated == true
    ' "$scratch/group_deactivated_event.json" >/dev/null
    expect_status "$(request group_reactivated "/api/v1/user_groups/$group_id" "${auth[@]}" --request PATCH \
        --data-urlencode deactivated=false)" 200
    expect_status "$(request group_reactivated_event "${events[@]}" --data-urlencode last_event_id=3)" 200
    jq -e --argjson group "$group_id" '
        .events[0] | .id == 4 and .op == "update" and .group_id == $group and .data.deactivated == false
    ' "$scratch/group_reactivated_event.json" >/dev/null
    expect_status "$(request group_final /api/v1/user_groups "${auth[@]}")" 200
    jq -e --argjson group "$group_id" --argjson owner "$owner_id" '
        any(.user_groups[]; .id == $group and .members == [$owner] and .name == "Native group renamed")
    ' "$scratch/group_final.json" >/dev/null
    expect_status "$(request group_queue_deleted /api/v1/events "${auth[@]}" --request DELETE \
        --data-urlencode "queue_id=$queue")" 200
    echo 'Native user group creation, profile updates, deactivation and reactivation synchronized over HTTPS.'
    exit 0
fi

if [ "$check_mode" = channel_folders ]; then
    expect_status "$(request initial_folders /api/v1/register "${auth[@]}" \
        --data-urlencode 'event_types=["channel_folder"]' \
        --data-urlencode 'fetch_event_types=["channel_folders"]')" 200
    queue=$(jq -er 'select(.channel_folders | type == "array") | .queue_id | strings' "$scratch/initial_folders.json")
    expect_status "$(request folder_created /api/v1/channel_folders/create "${auth[@]}" \
        --data-urlencode 'name=Native folder lifecycle' --data-urlencode 'description=Initial description')" 200
    folder_id=$(jq -er '.channel_folder_id | numbers' "$scratch/folder_created.json")
    events=(/api/v1/events "${auth[@]}" --get --data-urlencode "queue_id=$queue")
    expect_status "$(request folder_added "${events[@]}" --data-urlencode last_event_id=-1)" 200
    jq -e --argjson folder "$folder_id" '
        .events[0] | .id == 0 and .type == "channel_folder" and .op == "add"
        and .channel_folder.id == $folder and .channel_folder.rendered_description == "<p>Initial description</p>"
    ' "$scratch/folder_added.json" >/dev/null
    expect_status "$(request folder_changed "/api/v1/channel_folders/$folder_id" "${auth[@]}" --request PATCH \
        --data-urlencode 'name=Native folder renamed')" 200
    expect_status "$(request folder_renamed "${events[@]}" --data-urlencode last_event_id=0)" 200
    jq -e --argjson folder "$folder_id" '
        .events[0] | .id == 1 and .op == "update" and .channel_folder_id == $folder
        and .data.name == "Native folder renamed"
    ' "$scratch/folder_renamed.json" >/dev/null
    order=$(jq -cer --argjson folder "$folder_id" '
        [$folder] + [.channel_folders[].id]
    ' "$scratch/initial_folders.json")
    expect_status "$(request folder_reordered /api/v1/channel_folders "${auth[@]}" --request PATCH \
        --data-urlencode "order=$order")" 200
    expect_status "$(request folder_reorder_event "${events[@]}" --data-urlencode last_event_id=1)" 200
    jq -e --argjson order "$order" '
        .events[0] | .id == 2 and .op == "reorder" and .order == $order
    ' "$scratch/folder_reorder_event.json" >/dev/null
    for archived in true false; do
        last=2
        if [ "$archived" = false ]; then last=3; fi
        expect_status "$(request folder_archive_state "/api/v1/channel_folders/$folder_id" "${auth[@]}" \
            --request PATCH --data-urlencode "is_archived=$archived")" 200
        expect_status "$(request folder_archive_event "${events[@]}" --data-urlencode "last_event_id=$last")" 200
        jq -e --argjson folder "$folder_id" --argjson archived "$archived" '
            .events[0] | .op == "update" and .channel_folder_id == $folder and .data.is_archived == $archived
        ' "$scratch/folder_archive_event.json" >/dev/null
        expect_status "$(request active_folders /api/v1/channel_folders "${auth[@]}")" 200
        jq -e --argjson folder "$folder_id" --argjson archived "$archived" '
            any(.channel_folders[]; .id == $folder) != $archived
        ' "$scratch/active_folders.json" >/dev/null
        expect_status "$(request all_folders '/api/v1/channel_folders?include_archived=true' "${auth[@]}")" 200
        jq -e --argjson folder "$folder_id" --argjson archived "$archived" '
            any(.channel_folders[]; .id == $folder and .is_archived == $archived)
        ' "$scratch/all_folders.json" >/dev/null
    done
    expect_status "$(request folder_queue_deleted /api/v1/events "${auth[@]}" --request DELETE \
        --data-urlencode "queue_id=$queue")" 200
    echo 'Native channel folder creation, rename, reorder, archiving and restoration synchronized over HTTPS.'
    exit 0
fi

if [ "$check_mode" = default_channels ]; then
    default_channel=${6:?Pass a disposable public channel ID}
    expect_status "$(request initial /api/v1/register "${auth[@]}" \
        --data-urlencode 'event_types=["default_streams","default_stream_groups"]')" 200
    queue=$(jq -er '.queue_id | strings' "$scratch/initial.json")
    expect_status "$(request removed /api/v1/default_streams "${auth[@]}" --request DELETE \
        --data-urlencode "stream_id=$default_channel")" 200
    expect_status "$(request removal /api/v1/events "${auth[@]}" --get \
        --data-urlencode "queue_id=$queue" --data-urlencode last_event_id=-1)" 200
    jq -e --argjson channel "$default_channel" '.events[0] | .type == "default_streams" and all(.default_streams[]; . != $channel)' "$scratch/removal.json" >/dev/null
    expect_status "$(request added /api/v1/default_streams "${auth[@]}" --data-urlencode "stream_id=$default_channel")" 200
    expect_status "$(request addition /api/v1/events "${auth[@]}" --get \
        --data-urlencode "queue_id=$queue" --data-urlencode last_event_id=0)" 200
    jq -e --argjson channel "$default_channel" '.events[0] | .type == "default_streams" and any(.default_streams[]; . == $channel)' "$scratch/addition.json" >/dev/null
    expect_status "$(request removed_again /api/v1/default_streams "${auth[@]}" --request DELETE \
        --data-urlencode "stream_id=$default_channel")" 200
    expect_status "$(request removed_before_group /api/v1/events "${auth[@]}" --get \
        --data-urlencode "queue_id=$queue" --data-urlencode last_event_id=1)" 200
    jq -e '.events[0] | .id == 2 and .type == "default_streams"' "$scratch/removed_before_group.json" >/dev/null
    expect_status "$(request group_created /api/v1/default_stream_groups/create "${auth[@]}" \
        --data-urlencode 'group_name=Native entry channels' --data-urlencode 'description=New account channels' \
        --data-urlencode 'stream_names=["general"]')" 200
    expect_status "$(request group_added /api/v1/events "${auth[@]}" --get \
        --data-urlencode "queue_id=$queue" --data-urlencode last_event_id=2)" 200
    group=$(jq -er --argjson channel "$default_channel" '
        .events[] | select(.type == "default_stream_groups") | .default_stream_groups[]
        | select(.name == "Native entry channels" and any(.streams[]; . == $channel)) | .id | numbers
    ' "$scratch/group_added.json")
    expect_status "$(request member_removed "/api/v1/default_stream_groups/$group/streams" \
        "${auth[@]}" --request PATCH --data-urlencode op=remove \
        --data-urlencode 'stream_names=["general"]')" 200
    expect_status "$(request member_removed_event /api/v1/events "${auth[@]}" --get \
        --data-urlencode "queue_id=$queue" --data-urlencode last_event_id=3)" 200
    jq -e --argjson group "$group" '
        .events[0] | .id == 4 and .type == "default_stream_groups"
        and any(.default_stream_groups[]; .id == $group and .streams == [])
    ' "$scratch/member_removed_event.json" >/dev/null
    expect_status "$(request member_added "/api/v1/default_stream_groups/$group/streams" \
        "${auth[@]}" --request PATCH --data-urlencode op=add \
        --data-urlencode 'stream_names=["general"]')" 200
    expect_status "$(request member_added_event /api/v1/events "${auth[@]}" --get \
        --data-urlencode "queue_id=$queue" --data-urlencode last_event_id=4)" 200
    jq -e --argjson group "$group" --argjson channel "$default_channel" '
        .events[0] | .id == 5 and .type == "default_stream_groups"
        and any(.default_stream_groups[]; .id == $group and .streams == [$channel])
    ' "$scratch/member_added_event.json" >/dev/null
    expect_status "$(request group_rename "/api/v1/default_stream_groups/$group" "${auth[@]}" --request PATCH \
        --data-urlencode 'new_group_name=Native orientation')" 200
    expect_status "$(request group_snapshot /api/v1/register "${auth[@]}" \
        --data-urlencode 'event_types=["default_stream_groups"]')" 200
    extra_queue=$(jq -er --argjson group "$group" --argjson channel "$default_channel" '
        select(any(.realm_default_stream_groups[]; .id == $group and .name == "Native orientation"
            and any(.streams[]; . == $channel))) | .queue_id | strings
    ' "$scratch/group_snapshot.json")
    expect_status "$(request group_renamed_event /api/v1/events "${auth[@]}" --get \
        --data-urlencode "queue_id=$queue" --data-urlencode last_event_id=5)" 200
    jq -e --argjson group "$group" '
        .events[0] | .id == 6 and .type == "default_stream_groups"
        and any(.default_stream_groups[]; .id == $group and .name == "Native orientation")
    ' "$scratch/group_renamed_event.json" >/dev/null
    expect_status "$(request group_deleted "/api/v1/default_stream_groups/$group" "${auth[@]}" --request DELETE)" 200
    expect_status "$(request group_removed /api/v1/events "${auth[@]}" --get \
        --data-urlencode "queue_id=$queue" --data-urlencode last_event_id=6)" 200
    jq -e --argjson group "$group" '
        any(.events[]; .type == "default_stream_groups" and all(.default_stream_groups[]; .id != $group))
    ' "$scratch/group_removed.json" >/dev/null
    for id in "$queue" "$extra_queue"; do
        expect_status "$(request event_queue_deleted /api/v1/events "${auth[@]}" --request DELETE \
            --data-urlencode "queue_id=$id")" 200
    done
    if jq -e --argjson channel "$default_channel" 'any(.realm_default_streams[]; . == $channel)' \
        "$scratch/initial.json" >/dev/null; then
        expect_status "$(request restored_default /api/v1/default_streams "${auth[@]}" \
            --data-urlencode "stream_id=$default_channel")" 200
    fi
    echo 'Native default channels and groups persisted and synchronized over HTTPS.'
    exit 0
fi

if [ "$check_mode" = mute ]; then
    peer=${6:?Pass the disposable mute target}
    unread=${7:?Pass the unread message from the disposable mute target}
    expect_status "$(request initial_mutes /api/v1/register "${auth[@]}" \
        --data-urlencode 'event_types=["muted_users"]')" 200
    muted_queue=$(jq -er 'select(.muted_users == []) | .queue_id | strings' "$scratch/initial_mutes.json")
    expect_status "$(request initially_unread "/api/v1/messages/$unread" "${auth[@]}")" 200
    jq -e '(.message.flags | index("read")) == null' "$scratch/initially_unread.json" >/dev/null
    user_path="/api/v1/users/me/muted_users/$peer"
    expect_status "$(request mute "$user_path" "${auth[@]}" --request POST)" 200
    expect_status "$(request muted_event /api/v1/events "${auth[@]}" --get \
        --data-urlencode "queue_id=$muted_queue" --data-urlencode last_event_id=-1)" 200
    jq -e --argjson peer "$peer" '
        .events[0] | .type == "muted_users" and .id == 0
        and (.muted_users | length) == 1 and .muted_users[0].id == $peer and .muted_users[0].timestamp > 0
    ' "$scratch/muted_event.json" >/dev/null
    expect_status "$(request muted_snapshot /api/v1/register "${auth[@]}" \
        --data-urlencode 'event_types=["muted_users"]')" 200
    muted_snapshot_queue=$(jq -er --slurpfile event "$scratch/muted_event.json" '
        select(.muted_users == $event[0].events[0].muted_users) | .queue_id | strings
    ' "$scratch/muted_snapshot.json")
    expect_status "$(request muted_message "/api/v1/messages/$unread" "${auth[@]}")" 200
    jq -e '(.message.flags | index("read")) != null' "$scratch/muted_message.json" >/dev/null
    expect_status "$(request unmute "$user_path" "${auth[@]}" --request DELETE)" 200
    expect_status "$(request unmuted_event /api/v1/events "${auth[@]}" --get \
        --data-urlencode "queue_id=$muted_queue" --data-urlencode last_event_id=0)" 200
    jq -e '.events == [{id: 1, type: "muted_users", muted_users: []}]' "$scratch/unmuted_event.json" >/dev/null
    for queue_to_delete in "$muted_queue" "$muted_snapshot_queue"; do
        expect_status "$(request mute_queue_deleted /api/v1/events "${auth[@]}" --request DELETE \
            --data-urlencode "queue_id=$queue_to_delete")" 200
    done
    echo 'Native muting marked unread messages read and synchronized the setting over HTTPS.'
    exit 0
fi

if [ "$check_mode" = status ]; then
    peer=${6:?Pass the disposable status target}
    expect_status "$(request status_profile /api/v1/users/me "${auth[@]}")" 200
    own_id=$(jq -er '.user_id | numbers' "$scratch/status_profile.json")
    own_path="/api/v1/users/$own_id/status"
    peer_path="/api/v1/users/$peer/status"
    expect_status "$(request initial_status /api/v1/register "${auth[@]}" \
        --data-urlencode 'event_types=["user_status"]')" 200
    status_queue=$(jq -er 'select(.user_status == {}) | .queue_id | strings' "$scratch/initial_status.json")
    expect_status "$(request set_status /api/v1/users/me/status "${auth[@]}" \
        --data-urlencode 'status_text= Native status update ' --data-urlencode emoji_name=coffee)" 200
    expect_status "$(request status_event /api/v1/events "${auth[@]}" --get \
        --data-urlencode "queue_id=$status_queue" --data-urlencode last_event_id=-1)" 200
    jq -e --argjson own "$own_id" '.events == [{
        id: 0, type: "user_status", user_id: $own, status_text: "Native status update",
        emoji_name: "coffee", emoji_code: "2615", reaction_type: "unicode_emoji"
    }]' "$scratch/status_event.json" >/dev/null
    expect_status "$(request own_status "$own_path" "${auth[@]}")" 200
    jq -e --slurpfile event "$scratch/status_event.json" '
        .status == ($event[0].events[0] | del(.id, .type, .user_id))
    ' "$scratch/own_status.json" >/dev/null
    expect_status "$(request set_peer_status "$peer_path" "${auth[@]}" \
        --data-urlencode 'status_text=Admin set this status')" 200
    expect_status "$(request peer_status_event /api/v1/events "${auth[@]}" --get \
        --data-urlencode "queue_id=$status_queue" --data-urlencode last_event_id=0)" 200
    jq -e --argjson peer "$peer" '.events == [{
        id: 1, type: "user_status", user_id: $peer, status_text: "Admin set this status"
    }]' "$scratch/peer_status_event.json" >/dev/null
    expect_status "$(request status_snapshot /api/v1/register "${auth[@]}" \
        --data-urlencode 'event_types=["user_status"]')" 200
    status_snapshot_queue=$(jq -er --arg own "$own_id" --arg peer "$peer" \
        --slurpfile status "$scratch/own_status.json" '
        select(.user_status == {($own): $status[0].status, ($peer): {status_text: "Admin set this status"}})
        | .queue_id | strings
    ' "$scratch/status_snapshot.json")
    expect_status "$(request clear_status /api/v1/users/me/status "${auth[@]}" \
        --data-urlencode status_text= --data-urlencode emoji_name=)" 200
    expect_status "$(request clear_peer_status "$peer_path" "${auth[@]}" --data-urlencode status_text=)" 200
    expect_status "$(request cleared_status "$own_path" "${auth[@]}")" 200
    jq -e '.status == {}' "$scratch/cleared_status.json" >/dev/null
    for queue_to_delete in "$status_queue" "$status_snapshot_queue"; do
        expect_status "$(request status_queue_deleted /api/v1/events "${auth[@]}" --request DELETE \
            --data-urlencode "queue_id=$queue_to_delete")" 200
    done
    echo 'Native user status reads, changes, and register snapshot passed over HTTPS.'
    exit 0
fi

if [ "$check_mode" = realm_metadata ]; then
    realm_types='event_types=["realm_domains","realm_linkifiers","realm_playgrounds","realm_filters"]'
    modern='client_capabilities={"linkifier_url_template":true}'
    domain=rust-native.example.test
    pattern='NATIVE-(?P<id>[0-9]+)'
    expect_status "$(request initial_realm_metadata /api/v1/register "${auth[@]}" \
        --data-urlencode "$realm_types" --data-urlencode "$modern")" 200
    metadata_queue=$(jq -er '.queue_id | strings' "$scratch/initial_realm_metadata.json")
    expect_status "$(request add_domain /api/v1/realm/domains "${auth[@]}" \
        --data-urlencode "domain=$domain" --data-urlencode allow_subdomains=true)" 200
    expect_status "$(request add_linkifier /api/v1/realm/filters "${auth[@]}" \
        --data-urlencode "pattern=$pattern" --data-urlencode 'url_template=https://example.test/issue/{id}')" 200
    linkifier=$(jq -er '.id | numbers' "$scratch/add_linkifier.json")
    expect_status "$(request add_playground /api/v1/realm/playgrounds "${auth[@]}" \
        --data-urlencode 'name=Native Rust playground' --data-urlencode pygments_language=javascript \
        --data-urlencode 'url_template=https://example.test/code/{code}')" 200
    playground=$(jq -er '.id | numbers' "$scratch/add_playground.json")

    cursor=-1
    for event_type in realm_domains realm_linkifiers realm_playgrounds; do
        expect_status "$(request "$event_type" /api/v1/events "${auth[@]}" --get \
            --data-urlencode "queue_id=$metadata_queue" --data-urlencode "last_event_id=$cursor")" 200
        cursor=$(jq -er --arg type "$event_type" '.events[0] | select(.type == $type) | .id | numbers' \
            "$scratch/$event_type.json")
    done
    jq -e --arg domain "$domain" '.events[0] | .op == "add" and .realm_domain == {
        domain: $domain, allow_subdomains: true
    }' "$scratch/realm_domains.json" >/dev/null
    jq -e --argjson id "$linkifier" '.events[0].realm_linkifiers | any(.id == $id)' \
        "$scratch/realm_linkifiers.json" >/dev/null
    jq -e --argjson id "$playground" '.events[0].realm_playgrounds | any(.id == $id)' \
        "$scratch/realm_playgrounds.json" >/dev/null

    expect_status "$(request metadata_snapshot /api/v1/register "${auth[@]}" \
        --data-urlencode "$realm_types" --data-urlencode "$modern")" 200
    snapshot_queue=$(jq -er --arg domain "$domain" --arg pattern "$pattern" \
        --argjson linkifier "$linkifier" --argjson playground "$playground" '
        select(any(.realm_domains[]; .domain == $domain and .allow_subdomains)
            and any(.realm_linkifiers[]; .id == $linkifier and .pattern == $pattern
                and .url_template == "https://example.test/issue/{id}")
            and any(.realm_playgrounds[]; .id == $playground and .pygments_language == "javascript"
                and .url_template == "https://example.test/code/{code}") and .realm_filters == [])
        | .queue_id | strings
    ' "$scratch/metadata_snapshot.json")
    expect_status "$(request legacy_metadata /api/v1/register "${auth[@]}" \
        --data-urlencode "$realm_types")" 200
    legacy_queue=$(jq -er 'select(.realm_linkifiers == [] and .realm_filters == []) | .queue_id | strings' \
        "$scratch/legacy_metadata.json")
    expect_status "$(request remove_domain "/api/v1/realm/domains/$domain" "${auth[@]}" --request DELETE)" 200
    expect_status "$(request remove_linkifier "/api/v1/realm/filters/$linkifier" "${auth[@]}" --request DELETE)" 200
    expect_status "$(request remove_playground "/api/v1/realm/playgrounds/$playground" "${auth[@]}" --request DELETE)" 200
    for queue_to_delete in "$metadata_queue" "$snapshot_queue" "$legacy_queue"; do
        expect_status "$(request metadata_queue_deleted /api/v1/events "${auth[@]}" --request DELETE \
            --data-urlencode "queue_id=$queue_to_delete")" 200
    done
    echo 'Native realm domains, linkifiers, and playgrounds passed the HTTPS write and event checks.'
    exit 0
fi

if [ "$check_mode" = preferences ]; then
    expect_status "$(request initial_preferences /api/v1/register "${auth[@]}" \
        --data-urlencode 'event_types=["user_settings"]')" 200
    preferences_queue=$(jq -er '.queue_id | strings' "$scratch/initial_preferences.json")
    previous=$(jq -c '.user_settings.enable_sounds | booleans' "$scratch/initial_preferences.json")
    updated=$(jq -c 'not' <<<"$previous")
    expect_status "$(request change_preferences /api/v1/settings "${auth[@]}" --request PATCH \
        --data-urlencode "enable_sounds=$updated")" 200
    expect_status "$(request preferences_event /api/v1/events "${auth[@]}" --get \
        --data-urlencode "queue_id=$preferences_queue" --data-urlencode last_event_id=-1)" 200
    jq -e --argjson updated "$updated" '.events == [{
        id: 0, type: "user_settings", op: "update", property: "enable_sounds", value: $updated
    }]' "$scratch/preferences_event.json" >/dev/null
    expect_status "$(request preferences_snapshot /api/v1/register "${auth[@]}" \
        --data-urlencode 'event_types=["user_settings"]')" 200
    preferences_snapshot_queue=$(jq -er --argjson updated "$updated" '
        select(.user_settings.enable_sounds == $updated) | .queue_id | strings
    ' "$scratch/preferences_snapshot.json")
    expect_status "$(request restore_preferences /api/v1/settings "${auth[@]}" --request PATCH \
        --data-urlencode "enable_sounds=$previous")" 200
    expect_status "$(request display_preferences /api/v1/settings/web_display_preferences "${auth[@]}" \
        --request PATCH --data-urlencode web_calendar=persian)" 200
    expect_status "$(request restore_display_preferences /api/v1/settings/web_display_preferences "${auth[@]}" \
        --request PATCH --data-urlencode web_calendar=auto)" 200
    for queue_to_delete in "$preferences_queue" "$preferences_snapshot_queue"; do
        expect_status "$(request preferences_queue_deleted /api/v1/events "${auth[@]}" --request DELETE \
            --data-urlencode "queue_id=$queue_to_delete")" 200
    done
    echo 'Native personal preferences persisted and synchronized over HTTPS.'
    exit 0
fi

if [ "$check_mode" = export_consents ]; then
    peer_id=${6:?Pass the disposable member ID}
    peer_auth=${7:?Pass the disposable member auth file}
    owner_id=$(jq -er '.user_id | numbers' "$scratch/credentials.json")
    path=/api/v1/export/realm/consents
    expect_status "$(request consents "$path" "${auth[@]}")" 200
    jq -e --argjson owner "$owner_id" --argjson peer "$peer_id" '
        .export_consents | any(.user_id == $owner) and any(.user_id == $peer)
        and all(keys == ["consented", "email_address_visibility", "user_id"]
            and (.consented | type == "boolean") and (.email_address_visibility | type == "number"))
    ' "$scratch/consents.json" >/dev/null
    expect_status "$(request rejected_consents "$path" --config "$peer_auth")" 400
    jq -e '.code == "UNAUTHORIZED_PRINCIPAL" and (has("export_consents") | not)' \
        "$scratch/rejected_consents.json" >/dev/null
    echo 'Native HTTPS returned export-consent flags to an administrator and denied a member.'
    exit 0
fi

if [ "$check_mode" = read_receipts ]; then
    reader=${6:?Pass the disposable recipient ID}
    reader_auth=(--config "${7:?Pass the disposable recipient credentials}")
    expect_status "$(request sharing_enabled /api/v1/settings "${reader_auth[@]}" --request PATCH \
        --data-urlencode send_read_receipts=true)" 200
    expect_status "$(request receipt_sent /api/v1/messages "${auth[@]}" \
        --data-urlencode type=private --data-urlencode "to=[$reader]" \
        --data-urlencode 'content=Read receipts for a new direct message')" 200
    receipt_message=$(jq -er '.id | numbers' "$scratch/receipt_sent.json")
    receipts="/api/v1/messages/$receipt_message/read_receipts"
    expect_status "$(request receipts_unauthenticated "$receipts")" 401
    expect_status "$(request receipts_unread "$receipts" "${auth[@]}")" 200
    jq -e '.user_ids == []' "$scratch/receipts_unread.json" >/dev/null
    expect_status "$(request receipts_mark_read /api/v1/messages/flags "${reader_auth[@]}" \
        --data-urlencode "messages=[$receipt_message]" --data-urlencode op=add --data-urlencode flag=read)" 200
    expect_status "$(request receipts_shared "$receipts" "${auth[@]}")" 200
    jq -e --argjson reader "$reader" '.user_ids == [$reader]' "$scratch/receipts_shared.json" >/dev/null
    expect_status "$(request sharing_disabled /api/v1/settings "${reader_auth[@]}" --request PATCH \
        --data-urlencode send_read_receipts=false)" 200
    expect_status "$(request receipts_hidden "$receipts" "${auth[@]}")" 200
    jq -e '.user_ids == []' "$scratch/receipts_hidden.json" >/dev/null
    expect_status "$(request sharing_restored /api/v1/settings "${reader_auth[@]}" --request PATCH \
        --data-urlencode send_read_receipts=true)" 200
    echo 'Native read receipts reflected the reader and their sharing preference over HTTPS.'
    exit 0
fi

if [ "$check_mode" = directory ]; then
    peer=${6:?Pass the disposable directory peer}
    expect_status "$(request initial_directory /api/v1/register "${auth[@]}" \
        --data-urlencode 'event_types=["realm_user"]' \
        --data-urlencode 'client_capabilities={"user_list_incomplete":true}' \
        --data-urlencode client_gravatar=true)" 200
    directory_queue=$(jq -er --arg owner "$owner" --argjson peer "$peer" '
        select(.delivery_email == $owner and .is_owner and .is_admin and .is_moderator and (.is_guest | not)
            and (.avatar_url | strings | length > 0) and (.avatar_url_medium | strings | length > 0)
            and (.can_create_streams | type == "boolean")
            and any(.realm_users[]; .user_id == $peer and .full_name == "Mute fixture user")
            and all(.realm_users[]; has("is_active") | not)
            and (.realm_non_active_users | type == "array")
            and any(.cross_realm_bots[]; .email == "notification-bot@zulip.com" and .is_system_bot))
        | .queue_id | strings
    ' "$scratch/initial_directory.json")
    expect_status "$(request directory_queue_deleted /api/v1/events "${auth[@]}" --request DELETE \
        --data-urlencode "queue_id=$directory_queue")" 200
    guest_auth=${7:?Pass the disposable guest authorization file}
    owner_id=$(jq -er '.user_id | numbers' "$scratch/initial_directory.json")
    expect_status "$(request users_unauthenticated /api/v1/users)" 401
    expect_status "$(request users_owner /api/v1/users "${auth[@]}")" 200
    jq -e --argjson owner "$owner_id" --argjson peer "$peer" '
        any(.members[]; .user_id == $owner) and any(.members[]; .user_id == $peer)
    ' "$scratch/users_owner.json" >/dev/null
    expect_status "$(request users_guest /api/v1/users --config "$guest_auth")" 200
    jq -e --argjson owner "$owner_id" --argjson peer "$peer" '
        all(.members[]; .user_id != $owner) and any(.members[]; .user_id == $peer)
    ' "$scratch/users_guest.json" >/dev/null
    expect_status "$(request users_filtered /api/v1/users --config "$guest_auth" --get \
        --data-urlencode "user_ids=[$owner_id]")" 200
    jq -e '.members == []' "$scratch/users_filtered.json" >/dev/null
    expect_status "$(request guest_profile "/api/v1/users/$peer" "${auth[@]}")" 200
    jq -e --argjson peer "$peer" '.user.user_id == $peer and .user.role == 600' \
        "$scratch/guest_profile.json" >/dev/null
    expect_status "$(request guest_own_profile "/api/v1/users/$peer" --config "$guest_auth")" 200
    expect_status "$(request restricted_profile "/api/v1/users/$owner_id" --config "$guest_auth")" 400
    jq -e '.msg == "Insufficient permission"' "$scratch/restricted_profile.json" >/dev/null
    expect_status "$(request message_preview /api/v1/messages/render "${auth[@]}" \
        --data-urlencode 'content=**Native preview**')" 200
    jq -e '.rendered | contains("<strong>Native preview</strong>")' "$scratch/message_preview.json" >/dev/null
    expect_status "$(request narrow_fixture /api/v1/messages "${auth[@]}" \
        --data-urlencode type=private --data-urlencode "to=[$owner_id]" \
        --data-urlencode 'content=Native private narrow fixture')" 200
    narrow_message=$(jq -er '.id | numbers' "$scratch/narrow_fixture.json")
    narrow_filter=(--get --data-urlencode "msg_ids=[$narrow_message]"
        --data-urlencode 'narrow=[{"operator":"is","operand":"dm"}]')
    expect_status "$(request narrow_visible /api/v1/messages/matches_narrow "${auth[@]}" "${narrow_filter[@]}")" 200
    jq -e --arg message "$narrow_message" '.messages | has($message)' "$scratch/narrow_visible.json" >/dev/null
    expect_status "$(request narrow_hidden /api/v1/messages/matches_narrow \
        --config "$guest_auth" "${narrow_filter[@]}")" 200
    jq -e '.messages == {}' "$scratch/narrow_hidden.json" >/dev/null
    expect_status "$(request edited_message "/api/v1/messages/$narrow_message" "${auth[@]}" \
        --request PATCH --data-urlencode 'content=Native private edited fixture')" 200
    history="/api/v1/messages/$narrow_message/history"
    expect_status "$(request history_visible "$history" "${auth[@]}")" 200
    jq -e '.message_history | length == 2 and
        .[0].content == "Native private narrow fixture" and
        .[1].content == "Native private edited fixture" and
        .[1].prev_content == .[0].content and
        (.[1].content_html_diff | contains("highlight_text_inserted") and contains("highlight_text_deleted"))' \
        "$scratch/history_visible.json" >/dev/null
    expect_status "$(request history_hidden "$history" --config "$guest_auth")" 400
    expect_status "$(request history_unauthenticated "$history")" 401
    expect_status "$(request directory_presence_ping /api/v1/users/me/presence "${auth[@]}" \
        --data-urlencode status=active --data-urlencode last_update_id=-1)" 200
    expect_status "$(request directory_presence "/api/v1/users/$owner_id/presence" "${auth[@]}")" 200
    jq -e '.presence.aggregated.status == "active"' "$scratch/directory_presence.json" >/dev/null
    expect_status "$(request restricted_presence "/api/v1/users/$owner_id/presence" --config "$guest_auth")" 400
    jq -e '.msg == "Insufficient permission"' "$scratch/restricted_presence.json" >/dev/null
    expect_status "$(request modern_guest /api/v1/register --config "$guest_auth" \
        --data-urlencode 'event_types=["realm_user"]' \
        --data-urlencode 'client_capabilities={"user_list_incomplete":true}')" 200
    guest_queue=$(jq -er --argjson owner "$owner_id" --argjson peer "$peer" '
        select(.is_guest and any(.realm_users[]; .user_id == $peer)
            and all(.realm_users[]; .user_id != $owner)) | .queue_id | strings
    ' "$scratch/modern_guest.json")
    expect_status "$(request legacy_guest /api/v1/register --config "$guest_auth" \
        --data-urlencode 'event_types=["realm_user"]')" 200
    legacy_guest_queue=$(jq -er --argjson owner "$owner_id" '
        select(.is_guest and any(.realm_users[]; .user_id == $owner and .delivery_email == null
            and .full_name == "Unknown user" and .profile_data == {})) | .queue_id | strings
    ' "$scratch/legacy_guest.json")
    for guest_queue_to_delete in "$guest_queue" "$legacy_guest_queue"; do
        expect_status "$(request directory_guest_queue_deleted /api/v1/events --config "$guest_auth" --request DELETE \
            --data-urlencode "queue_id=$guest_queue_to_delete")" 200
    done
    echo 'Native event registration included the visible user directory and account permissions over HTTPS.'
    exit 0
fi

if [ "$check_mode" = registration_extras ]; then
    extras='event_types=["custom_profile_fields","stop_words","default_stream_groups","device","video_calls"]'
    expect_status "$(request initial_extras /api/v1/register "${auth[@]}" \
        --data-urlencode "$extras")" 200
    extras_queue=$(jq -er '
        select(.stop_words | index("the"))
        | select(.custom_profile_field_types.PRONOUNS.id == 8
            and any(.realm_default_stream_groups[]; .name == "Native example group" and (.streams | length == 1))
            and any(.devices[]; .push_key_id == 7 and .push_token_id == "AAAAAAAAAAE="))
        | select(.has_google_meet_token == false and .has_webex_token == false and .has_zoom_token == false)
        | .queue_id | strings
    ' "$scratch/initial_extras.json")
    expect_status "$(request initial_old_profile_fields /api/v1/register "${auth[@]}" \
        --user-agent 'ZulipMobile/27.191 (Android)' \
        --data-urlencode 'event_types=["custom_profile_fields"]')" 200
    old_extras_queue=$(jq -er 'select(.custom_profile_field_types | has("PRONOUNS") | not) | .queue_id | strings' \
        "$scratch/initial_old_profile_fields.json")
    expect_status "$(request native_profile_field /api/v1/realm/profile_fields "${auth[@]}" \
        --data-urlencode 'name=Native pronouns' --data-urlencode field_type=8)" 200
    field=$(jq -er '.id | numbers' "$scratch/native_profile_field.json")
    expect_status "$(request profile_fields_event /api/v1/events "${auth[@]}" --get \
        --data-urlencode "queue_id=$extras_queue" --data-urlencode last_event_id=-1)" 200
    jq -e --argjson field "$field" '.events[0] | .type == "custom_profile_fields"
        and any(.fields[]; .id == $field and .type == 8)' "$scratch/profile_fields_event.json" >/dev/null
    expect_status "$(request legacy_profile_fields_event /api/v1/events "${auth[@]}" --get \
        --data-urlencode "queue_id=$old_extras_queue" --data-urlencode last_event_id=-1)" 200
    jq -e --argjson field "$field" '.events[0] | .type == "custom_profile_fields"
        and any(.fields[]; .id == $field and .type == 1)' "$scratch/legacy_profile_fields_event.json" >/dev/null
    expect_status "$(request remove_native_profile_field "/api/v1/realm/profile_fields/$field" "${auth[@]}" \
        --request DELETE)" 200
    for queue_to_delete in "$extras_queue" "$old_extras_queue"; do
        expect_status "$(request extras_queue_deleted /api/v1/events "${auth[@]}" --request DELETE \
            --data-urlencode "queue_id=$queue_to_delete")" 200
    done
    echo 'Native registration included profile fields, devices, channel groups, search stop words and video-call settings.'
    exit 0
fi

if [ "$check_mode" = realm_bootstrap ]; then
    expect_status "$(request initial_realm /api/v1/register "${auth[@]}" \
        --data-urlencode 'event_types=["realm"]')" 200
    realm_queue=$(jq -er --arg origin "$origin" '
        select(.realm_name == "Native Compose fixture" and .realm_url == $origin
            and (.realm_uuid | test("^[a-f0-9-]{36}$")) and .realm_date_created > 0
            and .realm_authentication_methods.Email.enabled and .realm_email_auth_enabled
            and (.realm_can_create_private_channel_group | type == "number")
            and .server_supported_permission_settings.realm.can_access_all_users_group.require_system_group
            and .realm_default_external_accounts.github.text == "GitHub"
            and .max_topic_length == 60 and .max_message_length == 10000)
        | .queue_id | strings
    ' "$scratch/initial_realm.json")
    expect_status "$(request realm_logo "$(jq -er '.realm_logo_url' "$scratch/initial_realm.json")" "${auth[@]}")" 200
    expect_status "$(request realm_queue_deleted /api/v1/events "${auth[@]}" --request DELETE \
        --data-urlencode "queue_id=$realm_queue")" 200
    echo 'Native registration included the organization settings, server limits and permission catalog over HTTPS.'
    exit 0
fi

if [ "$check_mode" = disabled ]; then
    disabled_queue=$(register_presence presence_disabled \
        --data-urlencode 'client_capabilities={"simplified_presence_events":true}')
    jq -e '.presences == {} and .presence_last_update_id == -1' "$scratch/presence_disabled.json" >/dev/null
    expect_status "$(request ping_disabled /api/v1/users/me/presence "${auth[@]}" \
        --data-urlencode status=active --data-urlencode last_update_id=300)" 200
    jq -e '.presences == {} and .presence_last_update_id == 300' "$scratch/ping_disabled.json" >/dev/null
    expect_status "$(request no_presence_notice /api/v1/events "${auth[@]}" --get \
        --data-urlencode "queue_id=$disabled_queue" --data-urlencode last_event_id=-1)" 200
    jq -e '.events == [{id: 0, type: "heartbeat"}]' "$scratch/no_presence_notice.json" >/dev/null
    expect_status "$(request disabled_queue_deleted /api/v1/events "${auth[@]}" --request DELETE \
        --data-urlencode "queue_id=$disabled_queue")" 200
    echo 'An account with presence disabled skips presence updates and online events.'
    exit 0
fi

registration=(--data-urlencode 'event_types=["message","heartbeat"]'
    --data-urlencode 'fetch_event_types=[]')
expect_status "$(request unauthorized /api/v1/register "${registration[@]}")" 401
expect_status "$(request unreachable /internal/rust_event_notice --request POST)" 404
expect_status "$(request register /api/v1/register "${auth[@]}" "${registration[@]}")" 200
queue=$(jq -er '
    select(.last_event_id == -1 and (has("max_message_id") | not) and (has("alert_words") | not))
    | .queue_id | strings
' "$scratch/register.json")
poll=("/api/v1/events" "${auth[@]}" --get --data-urlencode "queue_id=$queue")
expect_status "$(request initial "${poll[@]}" --data-urlencode last_event_id=-1 \
    --data-urlencode dont_block=true)" 200
jq -e '.events == []' "$scratch/initial.json" >/dev/null

request waited "${poll[@]}" --data-urlencode last_event_id=-1 >"$scratch/wait-status" &
waiter=$!
sleep 1
kill -0 "$waiter"
content="Native event message ${scratch##*.}"
expect_status "$(request send /api/v1/messages "${auth[@]}" --data-urlencode type=channel \
    --data-urlencode to=general --data-urlencode 'topic=Native event smoke' \
    --data-urlencode "content=$content" --data-urlencode read_by_sender=true)" 200
message=$(jq -er '.id | numbers' "$scratch/send.json")
wait "$waiter"
expect_status "$(cat "$scratch/wait-status")" 200
jq -e --arg content "$content" --argjson message "$message" '
    (.events | length == 1) and .events[0].id == 0 and .events[0].type == "message"
    and .events[0].message.id == $message and .events[0].message.content == $content
    and (.events[0].flags | index("read")) != null and (.events[0] | has("message_dict") | not)
' "$scratch/waited.json" >/dev/null
expect_status "$(request retry "${poll[@]}" --data-urlencode last_event_id=-1 \
    --data-urlencode dont_block=true)" 200
diff -u "$scratch/waited.json" "$scratch/retry.json"
expect_status "$(request acknowledged "${poll[@]}" --data-urlencode last_event_id=0 \
    --data-urlencode dont_block=true)" 200
jq -e '.events == []' "$scratch/acknowledged.json" >/dev/null
expect_status "$(request stale "${poll[@]}" --data-urlencode last_event_id=-1 \
    --data-urlencode dont_block=true)" 400

register_typing() {
    local name=$1 capabilities=$2
    expect_status "$(request "$name" /api/v1/register "${auth[@]}" \
        --data-urlencode 'event_types=["typing"]' --data-urlencode 'fetch_event_types=["typing"]' \
        --data-urlencode "client_capabilities=$capabilities")" 200
    jq -er 'select(.last_event_id == -1) | .queue_id | strings' "$scratch/$name.json"
}

poll_queue() {
    local name=$1 event_queue=$2 cursor=$3
    shift 3
    expect_status "$(request "$name" /api/v1/events "${auth[@]}" --get \
        --data-urlencode "queue_id=$event_queue" --data-urlencode "last_event_id=$cursor" "$@")" 200
}

modern_queue=$(register_typing modern '{"stream_typing_notifications":true,"empty_topic_name":true}')
legacy_queue=$(register_typing legacy '{"stream_typing_notifications":true}')
direct_queue=$(register_typing direct '{}')
channel=$(jq -er '.events[0].message.stream_id | numbers' "$scratch/waited.json")
actor=$(jq -er '.events[0].message.sender_id | numbers' "$scratch/waited.json")
actor_email=$(jq -er '.events[0].message.sender_email | strings' "$scratch/waited.json")
expect_status "$(request channel_typing /api/v1/typing "${auth[@]}" --data-urlencode op=start \
    --data-urlencode type=channel --data-urlencode "stream_id=$channel" --data-urlencode 'topic=')" 200
poll_queue channel_modern "$modern_queue" -1
poll_queue channel_legacy "$legacy_queue" -1
for profile in modern legacy; do
    topic=''
    if [ "$profile" = legacy ]; then topic='general chat'; fi
    jq -e --arg topic "$topic" --arg email "$actor_email" --argjson channel "$channel" --argjson actor "$actor" '
        .events == [{
            id: 0, type: "typing", op: "start", message_type: "stream", topic: $topic,
            stream_id: $channel, sender: {user_id: $actor, email: $email}
        }]
    ' "$scratch/channel_$profile.json" >/dev/null
done
poll_queue channel_direct "$direct_queue" -1 --data-urlencode dont_block=true
jq -e '.events == []' "$scratch/channel_direct.json" >/dev/null

expect_status "$(request direct_typing /api/v1/typing "${auth[@]}" --data-urlencode op=stop \
    --data-urlencode "to=[$actor]")" 200
poll_queue direct_event "$direct_queue" -1
jq -e --arg email "$actor_email" --argjson actor "$actor" '
    .events == [{
        id: 0, type: "typing", op: "stop", message_type: "direct",
        sender: {user_id: $actor, email: $email}, recipients: [{user_id: $actor, email: $email}]
    }]
' "$scratch/direct_event.json" >/dev/null
poll_queue message_queue "$queue" 0 --data-urlencode dont_block=true
jq -e '.events == []' "$scratch/message_queue.json" >/dev/null
for typing_queue in "$modern_queue" "$legacy_queue" "$direct_queue"; do
    expect_status "$(request typing_deleted /api/v1/events "${auth[@]}" --request DELETE \
        --data-urlencode "queue_id=$typing_queue")" 200
done

modern_presence_queue=$(register_presence check_modern \
    --data-urlencode 'client_capabilities={"simplified_presence_events":true}' \
    --data-urlencode presence_history_limit_days=0)
slim_presence_queue=$(register_presence presence_slim --data-urlencode slim_presence=true)
legacy_presence_queue=$(register_presence presence_legacy)
jq -e '.presences == {} and .presence_last_update_id == -1' "$scratch/check_modern.json" >/dev/null
expect_status "$(request presence_update /api/v1/users/me/presence "${auth[@]}" \
    --data-urlencode status=active --data-urlencode last_update_id=-1)" 200
presence_cursor=$(jq -er --arg actor "$actor" '
    select(.presences[$actor].active_timestamp > 0 and .server_timestamp > 0)
    | .presence_last_update_id | select(. > 0)
' "$scratch/presence_update.json")
poll_queue check_modern_event "$modern_presence_queue" -1
jq -e --arg actor "$actor" --slurpfile updated "$scratch/presence_update.json" '
    .events == [{id: 0, type: "presence", presences: {($actor): $updated[0].presences[$actor]}}]
' "$scratch/check_modern_event.json" >/dev/null
poll_queue presence_slim_event "$slim_presence_queue" -1
poll_queue presence_legacy_event "$legacy_presence_queue" -1
jq -e --arg email "$actor_email" --argjson actor "$actor" --slurpfile slim "$scratch/presence_slim_event.json" '
    .events[0] | .id == 0 and .type == "presence" and .email == $email
    and .user_id == $actor and .server_timestamp > 0 and .presence.website.status == "active"
    and del(.email) == $slim[0].events[0]
' "$scratch/presence_legacy_event.json" >/dev/null

updated_presence_queue=$(register_presence presence_updated \
    --data-urlencode 'client_capabilities={"simplified_presence_events":true}')
jq -e --slurpfile updated "$scratch/presence_update.json" '
    .presences == $updated[0].presences and .presence_last_update_id == $updated[0].presence_last_update_id
' "$scratch/presence_updated.json" >/dev/null
expect_status "$(request presence_increment /api/v1/users/me/presence "${auth[@]}" \
    --data-urlencode status=active --data-urlencode "last_update_id=$presence_cursor")" 200
jq -e --argjson cursor "$presence_cursor" '.presences == {} and .presence_last_update_id == $cursor' \
    "$scratch/presence_increment.json" >/dev/null
for presence_queue in "$modern_presence_queue" "$slim_presence_queue" "$legacy_presence_queue" "$updated_presence_queue"; do
    expect_status "$(request presence_queue_deleted /api/v1/events "${auth[@]}" --request DELETE \
        --data-urlencode "queue_id=$presence_queue")" 200
done

register_topics() {
    local name=$1
    shift
    expect_status "$(request "$name" /api/v1/register "${auth[@]}" "$@")" 200
    jq -er '.queue_id | strings' "$scratch/$name.json"
}
modern_topic_queue=$(register_topics topics_modern --data-urlencode 'event_types=["user_topic"]' \
    --data-urlencode 'client_capabilities={"empty_topic_name":true}')
legacy_topic_queue=$(register_topics topics_legacy --data-urlencode 'event_types=["user_topic"]')
muted_topic_queue=$(register_topics topics_muted --data-urlencode 'event_types=["muted_topics"]')
expect_status "$(request mute_topic /api/v1/user_topics "${auth[@]}" --data-urlencode "stream_id=$channel" \
    --data-urlencode 'topic=' --data-urlencode visibility_policy=1)" 200
poll_queue modern_topic_event "$modern_topic_queue" -1
poll_queue legacy_topic_event "$legacy_topic_queue" -1
poll_queue muted_topic_event "$muted_topic_queue" -1
jq -e --argjson channel "$channel" '
    .events[0] | .type == "user_topic" and .id == 0 and .stream_id == $channel
    and .topic_name == "" and .visibility_policy == 1 and .last_updated > 0
' "$scratch/modern_topic_event.json" >/dev/null
jq -e --slurpfile modern "$scratch/modern_topic_event.json" '
    .events[0] == ($modern[0].events[0] | .topic_name = "general chat")
' "$scratch/legacy_topic_event.json" >/dev/null
jq -e '.events[0] | .type == "muted_topics" and any(.muted_topics[]; .[0] == "general" and .[1] == "")' \
    "$scratch/muted_topic_event.json" >/dev/null
snapshot_topic_queue=$(register_topics topics_snapshot --data-urlencode 'event_types=["muted_topics","user_topic"]')
jq -e --argjson channel "$channel" '
    (has("muted_topics") | not) and any(.user_topics[]; .stream_id == $channel
        and .topic_name == "general chat" and .visibility_policy == 1)
' "$scratch/topics_snapshot.json" >/dev/null
expect_status "$(request clear_topic /api/v1/users/me/subscriptions/muted_topics "${auth[@]}" --request PATCH \
    --data-urlencode "stream_id=$channel" --data-urlencode 'topic=general chat' --data-urlencode op=remove)" 200
poll_queue clear_topic_event "$modern_topic_queue" 0
jq -e '.events[0] | .id == 1 and .topic_name == "" and .visibility_policy == 0' \
    "$scratch/clear_topic_event.json" >/dev/null
poll_queue clear_topic_snapshot_event "$snapshot_topic_queue" -1
jq -e '.events | length == 1 and .[0].type == "user_topic" and .[0].visibility_policy == 0' \
    "$scratch/clear_topic_snapshot_event.json" >/dev/null
for queue_to_delete in "$modern_topic_queue" "$legacy_topic_queue" "$muted_topic_queue" "$snapshot_topic_queue"; do
    expect_status "$(request topic_queue_deleted /api/v1/events "${auth[@]}" --request DELETE \
        --data-urlencode "queue_id=$queue_to_delete")" 200
done

flag_registration=(--data-urlencode 'event_types=["message","update_message_flags"]'
    --data-urlencode 'fetch_event_types=["message","update_message_flags","starred_messages"]')
expect_status "$(request flag_register /api/v1/register "${auth[@]}" "${flag_registration[@]}")" 200
flag_queue=$(jq -er '.queue_id | strings' "$scratch/flag_register.json")
expect_status "$(request starred_add /api/v1/messages/flags "${auth[@]}" \
    --data-urlencode flag=starred --data-urlencode op=add --data-urlencode "messages=[$message]")" 200
poll_queue starred_notice "$flag_queue" -1
jq -e --argjson message "$message" '
    .events == [{id: 0, type: "update_message_flags", op: "add", operation: "add",
                flag: "starred", messages: [$message], all: false}]
' "$scratch/starred_notice.json" >/dev/null
expect_status "$(request unread_add /api/v1/messages/flags "${auth[@]}" \
    --data-urlencode flag=read --data-urlencode op=remove --data-urlencode "messages=[$message]")" 200
poll_queue unread_notice "$flag_queue" 0
jq -e --arg message "$message" --argjson channel "$channel" '
    .events[0] | .id == 1 and .type == "update_message_flags" and .op == "remove" and .flag == "read"
    and .message_details[$message] == {type: "stream", stream_id: $channel,
        topic: "Native event smoke", unmuted_stream_msg: true}
' "$scratch/unread_notice.json" >/dev/null
expect_status "$(request unread_snapshot /api/v1/register "${auth[@]}" "${flag_registration[@]}")" 200
unread_queue=$(jq -er --argjson message "$message" --argjson channel "$channel" '
    select((.starred_messages | index($message)) != null and .unread_msgs.count > 0
        and any(.unread_msgs.streams[]; .stream_id == $channel and .topic == "Native event smoke"
            and (.unread_message_ids | index($message)) != null)) | .queue_id | strings
' "$scratch/unread_snapshot.json")
expect_status "$(request read_add /api/v1/messages/flags "${auth[@]}" \
    --data-urlencode flag=read --data-urlencode op=add --data-urlencode "messages=[$message]")" 200
poll_queue read_notice "$unread_queue" -1
jq -e --argjson message "$message" '
    .events == [{id: 0, type: "update_message_flags", op: "add", operation: "add",
                flag: "read", messages: [$message], all: false}]
' "$scratch/read_notice.json" >/dev/null
for queue_to_delete in "$flag_queue" "$unread_queue"; do
    expect_status "$(request flag_queue_deleted /api/v1/events "${auth[@]}" --request DELETE \
        --data-urlencode "queue_id=$queue_to_delete")" 200
done

expect_status "$(request send_self /api/v1/messages "${auth[@]}" --data-urlencode type=direct \
    --data-urlencode "to=[$actor]" --data-urlencode 'content=Native recent direct message' \
    --data-urlencode read_by_sender=true)" 200
self_dm=$(jq -er '.id | numbers' "$scratch/send_self.json")
conversation_registration=(--data-urlencode 'event_types=["direct_message_conversation"]'
    --data-urlencode 'fetch_event_types=["recent_private_conversations"]')
expect_status "$(request conversations /api/v1/register "${auth[@]}" "${conversation_registration[@]}")" 200
conversation_queue=$(jq -er --argjson message "$self_dm" '
    select(.recent_private_conversations[0] == {user_ids: [], max_message_id: $message, pinned: false})
    | .queue_id | strings
' "$scratch/conversations.json")
expect_status "$(request pin_conversation /api/v1/users/me/dm_conversations/pin "${auth[@]}" \
    --data-urlencode 'user_ids=[]' --data-urlencode pinned=true)" 200
poll_queue conversation_pinned "$conversation_queue" -1
jq -e '.events == [{id: 0, type: "direct_message_conversation", user_ids: [], pinned: true}]' \
    "$scratch/conversation_pinned.json" >/dev/null
expect_status "$(request pinned_snapshot /api/v1/register "${auth[@]}" "${conversation_registration[@]}")" 200
pinned_queue=$(jq -er --argjson message "$self_dm" '
    select(any(.recent_private_conversations[]; .user_ids == [] and .max_message_id == $message and .pinned))
    | .queue_id | strings
' "$scratch/pinned_snapshot.json")
expect_status "$(request unpin_conversation /api/v1/users/me/dm_conversations/pin "${auth[@]}" \
    --data-urlencode 'user_ids=[]' --data-urlencode pinned=false)" 200
poll_queue conversation_unpinned "$conversation_queue" 0
jq -e '.events == [{id: 1, type: "direct_message_conversation", user_ids: [], pinned: false}]' \
    "$scratch/conversation_unpinned.json" >/dev/null
for queue_to_delete in "$conversation_queue" "$pinned_queue"; do
    expect_status "$(request conversation_queue_deleted /api/v1/events "${auth[@]}" --request DELETE \
        --data-urlencode "queue_id=$queue_to_delete")" 200
done

expect_status "$(request groups /api/v1/user_groups "${auth[@]}" --get \
    --data-urlencode include_deactivated_groups=true)" 200
expect_status "$(request folders /api/v1/channel_folders "${auth[@]}" --get \
    --data-urlencode include_archived=true)" 200
expect_status "$(request active_folders /api/v1/channel_folders "${auth[@]}")" 200
jq -e --slurpfile folders "$scratch/folders.json" '
    .channel_folders == [$folders[0].channel_folders[] | select(.is_archived | not)]
' "$scratch/active_folders.json" >/dev/null
expect_status "$(request realm_lists /api/v1/register "${auth[@]}" \
    --data-urlencode 'event_types=["user_group","channel_folder"]' \
    --data-urlencode 'fetch_event_types=["realm_user_groups","channel_folders"]' \
    --data-urlencode 'client_capabilities={"include_deactivated_groups":true}')" 200
realm_lists_queue=$(jq -er --slurpfile groups "$scratch/groups.json" --slurpfile folders "$scratch/folders.json" '
    select(.realm_user_groups == $groups[0].user_groups and any(.realm_user_groups[]; .is_system_group)
        and .channel_folders == $folders[0].channel_folders and any(.channel_folders[]; .is_archived))
    | .queue_id | strings
' "$scratch/realm_lists.json")
expect_status "$(request realm_lists_queue_deleted /api/v1/events "${auth[@]}" --request DELETE \
    --data-urlencode "queue_id=$realm_lists_queue")" 200

expect_status "$(request own_profile /api/v1/users/me "${auth[@]}")" 200
jq -e --arg email "$owner" --argjson actor "$actor" '
    .result == "success" and .delivery_email == $email and .user_id == $actor and .is_owner
' "$scratch/own_profile.json" >/dev/null
settings_registration=(--data-urlencode 'event_types=["user_settings","realm_user_settings_defaults"]')
expect_status "$(request settings /api/v1/register "${auth[@]}" "${settings_registration[@]}")" 200
settings_queue=$(jq -er '
    select((.user_settings.timezone | type) == "string"
        and (.user_settings.emojiset_choices | length) == 3
        and (.user_settings.available_notification_sounds | index("zulip")) != null
        and (.user_settings | has("api_key") | not)
        and (.realm_user_settings_defaults | has("timezone") | not)
        and (.realm_user_settings_defaults.resolved_topic_notice_auto_read_policy | type) == "string")
    | .queue_id | strings
' "$scratch/settings.json")
old_theme=$(jq -er '.realm_user_settings_defaults.color_scheme | numbers' "$scratch/settings.json")
new_theme=2
if [ "$old_theme" = 2 ]; then new_theme=1; fi
expect_status "$(request change_default /api/v1/realm/user_settings_defaults "${auth[@]}" --request PATCH \
    --data-urlencode "color_scheme=$new_theme")" 200
poll_queue default_changed "$settings_queue" -1
jq -e --argjson theme "$new_theme" '
    .events == [{id: 0, type: "realm_user_settings_defaults", op: "update", property: "color_scheme", value: $theme}]
' "$scratch/default_changed.json" >/dev/null
expect_status "$(request settings_snapshot /api/v1/register "${auth[@]}" "${settings_registration[@]}")" 200
settings_snapshot_queue=$(jq -er --argjson theme "$new_theme" --slurpfile original "$scratch/settings.json" '
    select(.realm_user_settings_defaults.color_scheme == $theme and .user_settings == $original[0].user_settings)
    | .queue_id | strings
' "$scratch/settings_snapshot.json")
expect_status "$(request reset_default /api/v1/realm/user_settings_defaults "${auth[@]}" --request PATCH \
    --data-urlencode "color_scheme=$old_theme")" 200
for queue_to_delete in "$settings_queue" "$settings_snapshot_queue"; do
    expect_status "$(request settings_queue_deleted /api/v1/events "${auth[@]}" --request DELETE \
        --data-urlencode "queue_id=$queue_to_delete")" 200
done

expect_status "$(request subscriptions /api/v1/users/me/subscriptions "${auth[@]}" --get \
    --data-urlencode include_subscribers=partial)" 200
subscriptions_registration=(--data-urlencode 'event_types=["subscription","default_streams"]'
    --data-urlencode include_subscribers=partial \
    --data-urlencode 'client_capabilities={"notification_settings_null":true}')
expect_status "$(request subscription_snapshot /api/v1/register "${auth[@]}" "${subscriptions_registration[@]}")" 200
subscriptions_queue=$(jq -er --argjson channel "$channel" --argjson actor "$actor" \
    --slurpfile subscriptions "$scratch/subscriptions.json" '
        select(.subscriptions == $subscriptions[0].subscriptions
            and any(.subscriptions[]; .stream_id == $channel and (.subscribers | index($actor)) != null)
            and (.realm_default_streams | type == "array")
            and (.unsubscribed | type == "array") and (.never_subscribed | type == "array"))
        | .queue_id | strings
    ' "$scratch/subscription_snapshot.json")
old_color=$(jq -er --argjson channel "$channel" '.subscriptions[] | select(.stream_id == $channel) | .color' \
    "$scratch/subscriptions.json")
new_color='#123abc'
if [ "$old_color" = "$new_color" ]; then new_color='#321cba'; fi
expect_status "$(request change_subscription "/api/v1/users/me/subscriptions/$channel" "${auth[@]}" --request PATCH \
    --data-urlencode property=color --data-urlencode "value=$new_color")" 200
poll_queue subscription_changed "$subscriptions_queue" -1
jq -e --arg color "$new_color" --argjson channel "$channel" '
    .events == [{id: 0, type: "subscription", op: "update", property: "color", value: $color, stream_id: $channel}]
' "$scratch/subscription_changed.json" >/dev/null
expect_status "$(request changed_subscription_snapshot /api/v1/register "${auth[@]}" "${subscriptions_registration[@]}")" 200
changed_subscriptions_queue=$(jq -er --arg color "$new_color" --argjson channel "$channel" '
    select(any(.subscriptions[]; .stream_id == $channel and .color == $color)) | .queue_id | strings
' "$scratch/changed_subscription_snapshot.json")
expect_status "$(request reset_subscription "/api/v1/users/me/subscriptions/$channel" "${auth[@]}" --request PATCH \
    --data-urlencode property=color --data-urlencode "value=$old_color")" 200
for queue_to_delete in "$subscriptions_queue" "$changed_subscriptions_queue"; do
    expect_status "$(request subscriptions_queue_deleted /api/v1/events "${auth[@]}" --request DELETE \
        --data-urlencode "queue_id=$queue_to_delete")" 200
done

expect_status "$(request alert_registration /api/v1/register "${auth[@]}" \
    --data-urlencode 'event_types=["alert_words"]')" 200
alert_queue=$(jq -er 'select((.alert_words | index("event snapshot marker")) != null) | .queue_id | strings' \
    "$scratch/alert_registration.json")
expect_status "$(request add_alert /api/v1/users/me/alert_words "${auth[@]}" \
    --data-urlencode 'alert_words=[" Native Rust notice ","NATIVE RUST NOTICE"]')" 200
poll_queue alert_added "$alert_queue" -1
jq -e '.events[0] | .type == "alert_words" and .id == 0
    and ([.alert_words[] | select(ascii_downcase == "native rust notice")] == ["NATIVE RUST NOTICE"])' \
    "$scratch/alert_added.json" >/dev/null
expect_status "$(request alert_list /api/v1/users/me/alert_words "${auth[@]}")" 200
jq -e --slurpfile event "$scratch/alert_added.json" '.alert_words == $event[0].events[0].alert_words' \
    "$scratch/alert_list.json" >/dev/null
expect_status "$(request remove_alert /api/v1/users/me/alert_words "${auth[@]}" --request DELETE \
    --data-urlencode 'alert_words=["native rust notice"]')" 200
poll_queue alert_removed "$alert_queue" 0
jq -e '.events[0] | .type == "alert_words" and .id == 1
    and (.alert_words | index("event snapshot marker")) != null
    and all(.alert_words[]; ascii_downcase != "native rust notice")' "$scratch/alert_removed.json" >/dev/null
expect_status "$(request delete_alert_queue /api/v1/events "${auth[@]}" --request DELETE \
    --data-urlencode "queue_id=$alert_queue")" 200

draft_registration=(--data-urlencode 'event_types=["drafts"]'
    --data-urlencode 'fetch_event_types=["drafts"]')
expect_status "$(request draft_register /api/v1/register "${auth[@]}" "${draft_registration[@]}")" 200
draft_queue=$(jq -er 'select(.drafts | type == "array") | .queue_id | strings' "$scratch/draft_register.json")
older_draft='{"type":"","to":[],"topic":"","content":"Older draft","timestamp":1700000000}'
newer_draft='{"type":"","to":[],"topic":"","content":"Newer draft","timestamp":1700000010}'
expect_status "$(request drafts_create /api/v1/drafts "${auth[@]}" \
    --data-urlencode "drafts=[$older_draft,$newer_draft]")" 200
older_id=$(jq -er '.ids[0] | numbers' "$scratch/drafts_create.json")
newer_id=$(jq -er '.ids[1] | numbers' "$scratch/drafts_create.json")
poll_queue drafts_added "$draft_queue" -1
jq -e --argjson older "$older_id" --argjson newer "$newer_id" '
    .events[0] | .id == 0 and .type == "drafts" and .op == "add"
    and ([.drafts[].id] == [$older, $newer])
' "$scratch/drafts_added.json" >/dev/null
expect_status "$(request drafts_snapshot /api/v1/register "${auth[@]}" "${draft_registration[@]}")" 200
snapshot_queue=$(jq -er --argjson older "$older_id" --argjson newer "$newer_id" '
    select([.drafts[].id | select(. == $older or . == $newer)] == [$newer, $older])
    | .queue_id | strings
' "$scratch/drafts_snapshot.json")
expect_status "$(request drafts_patch "/api/v1/drafts/$older_id" "${auth[@]}" --request PATCH \
    --data-urlencode 'draft={"type":"","to":[],"topic":"","content":"Edited draft","timestamp":1700000020}')" 200
poll_queue drafts_updated "$draft_queue" 0
jq -e --argjson older "$older_id" '
    .events[0] | .id == 1 and .type == "drafts" and .op == "update"
    and .draft.id == $older and .draft.content == "Edited draft"
' "$scratch/drafts_updated.json" >/dev/null
expect_status "$(request drafts_delete "/api/v1/drafts/$older_id" "${auth[@]}" --request DELETE)" 200
poll_queue drafts_removed "$draft_queue" 1
jq -e --argjson older "$older_id" '
    .events[0] == {id: 2, type: "drafts", op: "remove", draft_id: $older}
' "$scratch/drafts_removed.json" >/dev/null
expect_status "$(request drafts_delete_newer "/api/v1/drafts/$newer_id" "${auth[@]}" --request DELETE)" 200
for drafts_queue in "$draft_queue" "$snapshot_queue"; do
    expect_status "$(request draft_queue_deleted /api/v1/events "${auth[@]}" --request DELETE \
        --data-urlencode "queue_id=$drafts_queue")" 200
done

expect_status "$(request deleted /api/v1/events "${auth[@]}" --request DELETE \
    --data-urlencode "queue_id=$queue")" 200
expect_status "$(request missing "${poll[@]}" --data-urlencode last_event_id=0 \
    --data-urlencode dont_block=true)" 400
jq -e '.code == "BAD_EVENT_QUEUE_ID"' "$scratch/missing.json" >/dev/null
echo 'Native long polling, message, typing, presence, topic preferences, message flags, realm lists, settings, subscriptions, alert words, direct conversations and draft delivery, acknowledgment and queue deletion passed.'
