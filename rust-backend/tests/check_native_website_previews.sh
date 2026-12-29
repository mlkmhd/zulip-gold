# Sourced after the native website preview worker and the disposable proxy start.
(
    set -Eeuo pipefail
    trap 'printf "Website preview fixture failed at line %s\n" "$LINENO" >&2' ERR

    query --set=owner="$owner" <<'SQL' | jq -er '"user = " + ((.email + ":" + .key) | @json)' >"$scratch/website-preview-auth"
SELECT json_build_object('email',delivery_email,'key',api_key)
FROM zulip.zerver_userprofile account JOIN zulip.zerver_realm realm ON account.realm_id=realm.id
WHERE account.delivery_email=:'owner' AND realm.string_id='';
SQL
    owner_id=$(query --set=owner="$owner" <<'SQL'
SELECT account.id FROM zulip.zerver_userprofile account JOIN zulip.zerver_realm realm ON account.realm_id=realm.id
WHERE account.delivery_email=:'owner' AND realm.string_id='';
SQL
)
    enabled=$(query -c "SELECT inline_url_embed_preview FROM zulip.zerver_realm WHERE string_id=''")
    enabled_images=$(query -c "SELECT inline_image_preview FROM zulip.zerver_realm WHERE string_id=''")
    query -c "UPDATE zulip.zerver_realm SET inline_url_embed_preview=true, inline_image_preview=true WHERE string_id=''"
    http() {
        local path=$1 status
        shift
        status=$(native_test_request "$scratch/website-preview-headers" "$scratch/website-preview-body" \
            --silent --show-error --max-time 35 --noproxy '*' --cacert "$certificate" \
            --resolve "$ZULIP_NATIVE_HOST:$ZULIP_NATIVE_HTTPS_PORT:127.0.0.1" \
            --config "$scratch/website-preview-auth" "$@" "$ZULIP_NATIVE_BROWSER_ORIGIN$path")
        if [ "$status" != 200 ]; then
            printf 'Website preview request %s returned HTTP %s\n' "$path" "$status" >&2
            jq -r '.msg // empty' "$scratch/website-preview-body" >&2 || true
            return 1
        fi
    }
    send() {
        http /api/v1/messages --data-urlencode type=direct --data-urlencode "to=[$owner_id]" \
            --data-urlencode "content=$1"
        jq -er '.id | numbers' "$scratch/website-preview-body"
    }

    collect_preview_events() {
        local message=$1 verify=$2 cursor=$3 attempt
        for attempt in {1..20}; do
            http /api/v1/events --get --data-urlencode "queue_id=$queue" \
                --data-urlencode "last_event_id=$cursor" --data-urlencode dont_block=true
            jq -c '.events[]' "$scratch/website-preview-body" >>"$scratch/website-preview-events"
            cursor=$(jq -er --argjson cursor "$cursor" '[.events[].id, $cursor] | max' \
                "$scratch/website-preview-body")
            if jq -es --argjson message "$message" '
                any(.[]; .type == "update_message" and .rendering_only == true and .message_id == $message)
            ' "$scratch/website-preview-events" >/dev/null; then
                jq -es --argjson message "$message" --argjson cursor "$cursor" "$verify" \
                    "$scratch/website-preview-events"
                return
            fi
            sleep 1
        done
        return 1
    }

    own=$(send "$ZULIP_NATIVE_BROWSER_ORIGIN/#narrow")
    quoted=$(send '> http://website-fixture.test/quoted')
    http /api/v1/register --data-urlencode 'event_types=["message","update_message"]'
    queue=$(jq -er '.queue_id | strings' "$scratch/website-preview-body")
    cursor=$(jq -er '.last_event_id | numbers' "$scratch/website-preview-body")
    : >"$scratch/website-preview-events"
    message=$(send 'http://website-fixture.test/redirect')
    cursor=$(collect_preview_events "$message" '
        map(select(.message.id == $message or .message_id == $message)) as $matching
        | select(($matching | length) == 2)
        | select($matching[0].type == "message" and $matching[0].id < $matching[1].id)
        | select($matching[1].rendering_only and ($matching[1].rendered_content
            | contains("message_embed") and contains("A &amp; B")
              and contains("A &lt;picture&gt;") and contains("https://camo.example.test/")))
        | $cursor
    ' "$cursor")
    http "/api/v1/messages/$message"
    jq -e '.message.content | contains("message_embed_title") and contains("A &amp; B")' \
        "$scratch/website-preview-body" >/dev/null
    http "/api/v1/messages/$message" --get --data-urlencode apply_markdown=false
    jq -e '.message.content == "http://website-fixture.test/redirect"' "$scratch/website-preview-body" >/dev/null

    : >"$scratch/website-preview-events"
    http "/api/v1/messages/$message" --request PATCH --data-urlencode 'content=http://website-fixture.test/edited'
    cursor=$(collect_preview_events "$message" '
        map(select(.message_id == $message)) as $matching
        | select(($matching | length) == 2)
        | select($matching[0].rendering_only == false and $matching[0].content == "http://website-fixture.test/edited")
        | select($matching[1].rendering_only and ($matching[1].rendered_content
            | contains("Replacement title") and (contains("A &amp; B") | not)))
        | $cursor
    ' "$cursor")
    http "/api/v1/messages/$message"
    jq -e '.message.content | contains("message_embed_title") and contains("Replacement title")' \
        "$scratch/website-preview-body" >/dev/null
    http "/api/v1/messages/$message" --get --data-urlencode apply_markdown=false
    jq -e '.message.content == "http://website-fixture.test/edited"' "$scratch/website-preview-body" >/dev/null

    youtube_url='http://www.youtube.com/watch?v=NativeFixture01&feature=fixture'
    : >"$scratch/website-preview-events"
    video=$(send "$youtube_url")
    cursor=$(collect_preview_events "$video" '
        map(select(.message.id == $message or .message_id == $message)) as $matching
        | select(($matching | length) == 2 and $matching[0].id < $matching[1].id)
        | select($matching[1].rendered_content
            | contains("youtube-video message_inline_image")
              and contains("data-id=\"NativeFixture01\"")
              and contains("YouTube - Native &amp; local lesson")
              and contains("https://camo.example.test/")
              and (contains("message_embed") | not))
        | $cursor
    ' "$cursor")
    http "/api/v1/messages/$video" --get --data-urlencode apply_markdown=false
    jq -e --arg url "$youtube_url" '.message.content == $url' "$scratch/website-preview-body" >/dev/null
    http "/api/v1/messages/$video" --request PATCH --data-urlencode 'content=Video link removed'
    http "/api/v1/messages/$video"
    jq -e '.message.content == "<p>Video link removed</p>"' "$scratch/website-preview-body" >/dev/null

    vimeo_url=http://vimeo.com/246801357
    : >"$scratch/website-preview-events"
    vimeo=$(send "$vimeo_url")
    collect_preview_events "$vimeo" '
        map(select(.message.id == $message or .message_id == $message)) as $matching
        | select(($matching | length) == 2 and $matching[0].id < $matching[1].id)
        | select($matching[1].rendered_content
            | contains("vimeo-video message_inline_image")
              and contains("data-id=\"246801357\"")
              and contains("Vimeo - A local Vimeo lesson")
              and contains("https://camo.example.test/"))
        | $cursor
    ' "$cursor" >/dev/null
    http "/api/v1/messages/$vimeo" --request PATCH --data-urlencode 'content=Vimeo link removed'
    http "/api/v1/messages/$vimeo"
    jq -e '.message.content == "<p>Vimeo link removed</p>"' "$scratch/website-preview-body" >/dev/null

    http /api/v1/register --data-urlencode 'event_types=["url_embed_data"]'
    draft_queue=$(jq -er '.queue_id | strings' "$scratch/website-preview-body")
    draft='See http://website-fixture.test/draft'
    render_draft() {
        http /api/v1/messages/render --data-urlencode "content=$draft" \
            --data-urlencode populate_url_embed_data=true
    }
    render_draft
    jq -e '.rendered | contains("http://website-fixture.test/draft") and (contains("message_embed") | not)' \
        "$scratch/website-preview-body" >/dev/null
    http /api/v1/events --get --data-urlencode "queue_id=$draft_queue" --data-urlencode last_event_id=-1
    jq -e --arg draft "$draft" '
        any(.events[]; .type == "url_embed_data" and .content == $draft
            and (.rendered_content | contains("message_embed_title") and contains("Unsaved draft title")))
    ' "$scratch/website-preview-body" >/dev/null
    render_draft
    jq -e '.rendered | contains("message_embed_title") and contains("Unsaved draft title")' \
        "$scratch/website-preview-body" >/dev/null
    # A fresh queue keeps the video draft check independent of the earlier card.
    http /api/v1/events --request DELETE --data-urlencode "queue_id=$draft_queue"
    http /api/v1/register --data-urlencode 'event_types=["url_embed_data"]'
    draft_queue=$(jq -er '.queue_id | strings' "$scratch/website-preview-body")
    draft="See $youtube_url"
    render_draft
    jq -e '.rendered | contains("youtube-video") and contains("NativeFixture01")
        and (contains("YouTube - Native") | not)' "$scratch/website-preview-body" >/dev/null
    http /api/v1/events --get --data-urlencode "queue_id=$draft_queue" --data-urlencode last_event_id=-1
    jq -e --arg draft "$draft" '
        any(.events[]; .type == "url_embed_data" and .content == $draft
            and (.rendered_content | contains("youtube-video") and contains("YouTube - Native &amp; local lesson")))
    ' "$scratch/website-preview-body" >/dev/null
    render_draft
    jq -e '.rendered | contains("youtube-video") and contains("YouTube - Native &amp; local lesson")' \
        "$scratch/website-preview-body" >/dev/null
    http /api/v1/events --request DELETE --data-urlencode "queue_id=$draft_queue"

    http /api/v1/register --data-urlencode 'event_types=["url_embed_data"]'
    draft_queue=$(jq -er '.queue_id | strings' "$scratch/website-preview-body")
    draft="[Training video]($vimeo_url)"
    render_draft
    jq -e '.rendered | contains("Training video") and (contains("vimeo-video") | not)' \
        "$scratch/website-preview-body" >/dev/null
    http /api/v1/events --get --data-urlencode "queue_id=$draft_queue" --data-urlencode last_event_id=-1
    jq -e --arg draft "$draft" '
        any(.events[]; .type == "url_embed_data" and .content == $draft
            and (.rendered_content | contains("vimeo-video") and contains("Training video")
                and (contains("Vimeo - A local Vimeo lesson") | not)))
    ' "$scratch/website-preview-body" >/dev/null
    vimeo_cursor=$(jq -er '[.events[].id] | max' "$scratch/website-preview-body")
    render_draft
    jq -e '.rendered | contains("vimeo-video") and contains("Training video")' \
        "$scratch/website-preview-body" >/dev/null
    query -c "UPDATE zulip.zerver_realm SET inline_image_preview=false WHERE string_id=''"
    render_draft
    jq -e '.rendered | contains("Training video") and (contains("vimeo-video") | not)' \
        "$scratch/website-preview-body" >/dev/null
    http /api/v1/events --get --data-urlencode "queue_id=$draft_queue" --data-urlencode "last_event_id=$vimeo_cursor"
    jq -e --arg draft "$draft" '
        any(.events[]; .type == "url_embed_data" and .content == $draft
            and (.rendered_content | contains("message_embed") and contains("Training video")
                and (contains("vimeo-video") | not)))
    ' "$scratch/website-preview-body" >/dev/null
    http /api/v1/events --request DELETE --data-urlencode "queue_id=$draft_queue"
    query -c "UPDATE zulip.zerver_realm SET inline_image_preview=true WHERE string_id=''"

    image_url=https://media-fixture.test/picture.png
    image=$(send "[A fixture image]($image_url)")
    http "/api/v1/messages/$image"
    jq -e --arg url "$image_url" '.message.content | contains($url)
        and contains("A fixture image") and contains("message_inline_image")
        and contains("https://camo.example.test/") and (contains("message_embed") | not)' \
        "$scratch/website-preview-body" >/dev/null
    http "/api/v1/messages/$image" --get --data-urlencode apply_markdown=false
    jq -e --arg url "$image_url" '.message.content == ("[A fixture image](" + $url + ")")' \
        "$scratch/website-preview-body" >/dev/null
    video_url=https://media-fixture.test/clip.mp4
    http "/api/v1/messages/$image" --request PATCH --data-urlencode "content=[A fixture video]($video_url)"
    http "/api/v1/messages/$image"
    jq -e --arg url "$video_url" '.message.content | contains($url)
        and contains("message_inline_video") and contains("<video ")
        and contains("https://camo.example.test/") and (contains("message_embed") | not)' \
        "$scratch/website-preview-body" >/dev/null
    http "/api/v1/messages/$image" --request PATCH --data-urlencode 'content=External media removed'
    http "/api/v1/messages/$image"
    jq -e '.message.content == "<p>External media removed</p>"' "$scratch/website-preview-body" >/dev/null

    dropbox_image='https://www.dropbox.com/scl/fi/fixture/photo.png?rlkey=fixture&raw=0'
    dropbox_raw_image='https://www.dropbox.com/scl/fi/fixture/photo.png?rlkey=fixture&amp;raw=1'
    dropbox_video='https://www.dropbox.com/scl/fi/fixture/clip.mp4?rlkey=fixture'
    dropbox_raw_video='https://www.dropbox.com/scl/fi/fixture/clip.mp4?rlkey=fixture&amp;raw=1'
    shared_image=$(send "[Shared fixture image]($dropbox_image)")
    http "/api/v1/messages/$shared_image"
    jq -e --arg raw "$dropbox_raw_image" '.message.content | contains($raw)
        and contains("Shared fixture image") and contains("message_inline_image")
        and contains("https://camo.example.test/") and (contains("message_embed") | not)' \
        "$scratch/website-preview-body" >/dev/null
    http "/api/v1/messages/$shared_image" --get --data-urlencode apply_markdown=false
    jq -e --arg url "$dropbox_image" '.message.content == ("[Shared fixture image](" + $url + ")")' \
        "$scratch/website-preview-body" >/dev/null
    http "/api/v1/messages/$shared_image" --request PATCH --data-urlencode "content=[Shared fixture video]($dropbox_video)"
    http "/api/v1/messages/$shared_image"
    jq -e --arg raw "$dropbox_raw_video" '.message.content | contains($raw) and contains("message_inline_video")
        and contains("<video ") and contains("https://camo.example.test/")' \
        "$scratch/website-preview-body" >/dev/null
    http /api/v1/messages/render --data-urlencode "content=[Shared fixture image]($dropbox_image)"
    jq -e --arg raw "$dropbox_raw_image" '.rendered | contains($raw) and contains("message_inline_image")' \
        "$scratch/website-preview-body" >/dev/null

    github_url=https://github.com/native-fixture/mock/blob/main/artwork/panel.png
    github_raw=https://raw.githubusercontent.com/native-fixture/mock/main/artwork/panel.png
    github_encoded=$(printf '%s' "$github_raw" | od -An -v -tx1 | tr -d '[:space:]')
    github_image=$(send "[Repository fixture image]($github_url)")
    http "/api/v1/messages/$github_image"
    jq -e --arg url "$github_url" --arg source "$github_encoded" '
        .message.content | contains($url) and contains($source)
        and contains("Repository fixture image") and contains("message_inline_image")
        and contains("https://camo.example.test/") and (contains("message_embed") | not)
    ' "$scratch/website-preview-body" >/dev/null

    wiki_url='https://en.wikipedia.org/wiki/File:Fixture.png'
    wiki_raw='https://en.wikipedia.org/wiki/Special:FilePath/File:Fixture.png'
    wiki_encoded=$(printf '%s' "$wiki_raw" | od -An -v -tx1 | tr -d '[:space:]')
    wiki_image=$(send "[Encyclopedia fixture image]($wiki_url)")
    http "/api/v1/messages/$wiki_image"
    jq -e --arg url "$wiki_url" --arg raw "$wiki_raw" --arg source "$wiki_encoded" '
        .message.content | contains($url) and contains($raw) and contains($source)
        and contains("Encyclopedia fixture image") and contains("message_inline_image")
    ' "$scratch/website-preview-body" >/dev/null
    linx_url=https://linx.li/fixture.png
    linx_raw=https://linx.li/s/fixture.png
    linx_encoded=$(printf '%s' "$linx_raw" | od -An -v -tx1 | tr -d '[:space:]')
    http /api/v1/messages/render --data-urlencode "content=[Hosted fixture image]($linx_url)"
    jq -e --arg raw "$linx_raw" --arg source "$linx_encoded" '
        .rendered | contains($raw) and contains($source) and contains("message_inline_image")
    ' "$scratch/website-preview-body" >/dev/null

    query -c "UPDATE zulip.zerver_realm SET inline_url_embed_preview=false WHERE string_id=''"
    dropbox_folder=http://www.dropbox.com/scl/fo/fixture/shared # codespell:ignore fo
    dropbox_file=http://www.dropbox.com/scl/fi/fixture/notes.pdf
    http /api/v1/events --request DELETE --data-urlencode "queue_id=$queue"
    http /api/v1/register --data-urlencode 'event_types=["message","update_message"]'
    queue=$(jq -er '.queue_id | strings' "$scratch/website-preview-body")
    cursor=$(jq -er '.last_event_id | numbers' "$scratch/website-preview-body")
    : >"$scratch/website-preview-events"
    folder=$(send "[Shared fixture folder]($dropbox_folder) http://website-fixture.test/no-card")
    collect_preview_events "$folder" '
        select(any(.[]; .type == "update_message" and .message_id == $message and .rendering_only
            and (.rendered_content | contains("Shared fixture folder") and contains("Dropbox folder")
                and contains("Click to open folder.") and contains("https://camo.example.test/")
                and (contains("Metadata fixture title") | not))))
        | $cursor
    ' "$cursor" >/dev/null
    http /api/v1/register --data-urlencode 'event_types=["url_embed_data"]'
    draft_queue=$(jq -er '.queue_id | strings' "$scratch/website-preview-body")
    draft="[Shared fixture document]($dropbox_file)"
    render_draft
    jq -e '.rendered | contains("Shared fixture document") and (contains("message_embed") | not)' \
        "$scratch/website-preview-body" >/dev/null
    http /api/v1/events --get --data-urlencode "queue_id=$draft_queue" --data-urlencode last_event_id=-1
    jq -e --arg draft "$draft" '
        any(.events[]; .type == "url_embed_data" and .content == $draft
            and (.rendered_content | contains("Dropbox file") and contains("Click to open file.")
                and (contains("Metadata fixture title") | not)))
    ' "$scratch/website-preview-body" >/dev/null
    http /api/v1/events --request DELETE --data-urlencode "queue_id=$draft_queue"
    http /api/v1/messages/render --data-urlencode "content=[A local lesson]($youtube_url)"
    jq -e '.rendered | contains("A local lesson") and contains("youtube-video")
        and (contains("YouTube - Native") | not)' "$scratch/website-preview-body" >/dev/null
    http /api/v1/messages/render --data-urlencode "content=> $youtube_url"
    jq -e '.rendered | contains("blockquote") and (contains("youtube-video") | not)' \
        "$scratch/website-preview-body" >/dev/null
    query -c "UPDATE zulip.zerver_realm SET inline_image_preview=false WHERE string_id=''"
    http /api/v1/messages/render --data-urlencode "content=$youtube_url"
    jq -e '.rendered | contains("NativeFixture01") and (contains("youtube-video") | not)' \
        "$scratch/website-preview-body" >/dev/null

    website_proxy_log >"$scratch/website-preview-wire"
    test "$(grep -Fc 'GET http://website-fixture.test/redirect HTTP/1.1' "$scratch/website-preview-wire")" = 1
    test "$(grep -Fc 'GET http://website-fixture.test/card HTTP/1.1' "$scratch/website-preview-wire")" = 1
    test "$(grep -Fc 'GET http://website-fixture.test/edited HTTP/1.1' "$scratch/website-preview-wire")" = 1
    test "$(grep -Fc 'GET http://website-fixture.test/draft HTTP/1.1' "$scratch/website-preview-wire")" = 1
    test "$(grep -Fc "GET $youtube_url HTTP/1.1" "$scratch/website-preview-wire")" = 2
    test "$(grep -Fc "GET $vimeo_url HTTP/1.1" "$scratch/website-preview-wire")" = 3
    test "$(grep -Fc "GET $dropbox_folder HTTP/1.1" "$scratch/website-preview-wire")" = 1
    test "$(grep -Fc "GET $dropbox_file HTTP/1.1" "$scratch/website-preview-wire")" = 1
    test "$(grep -c '^GET ' "$scratch/website-preview-wire")" = 11
    test "$(query --set=own="$own" --set=quoted="$quoted" <<'SQL'
SELECT count(*) FROM zulip.native_website_preview WHERE message_id IN (:own,:quoted);
SQL
)" = 0
    http /api/v1/events --request DELETE --data-urlencode "queue_id=$queue"
    query --set=enabled="$enabled" --set=enabled_images="$enabled_images" <<'SQL'
UPDATE zulip.zerver_realm SET inline_url_embed_preview=:'enabled', inline_image_preview=:'enabled_images'
WHERE string_id='';
SQL
    printf 'Native website previews delivered cards, video provider thumbnails, external media and Dropbox media.\n'
)
