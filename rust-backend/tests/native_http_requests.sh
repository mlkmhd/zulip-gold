# Reuse the production rate limit in the shared installation fixture.
native_test_request() {
    local headers=$1 output=$2 status delay attempt
    shift 2
    for attempt in 1 2 3; do
        status=$(curl --dump-header "$headers" --output "$output" --write-out '%{http_code}' "$@") || return
        if [ "$status" != 429 ] || [ "$attempt" = 3 ]; then
            break
        fi
        delay=$(awk 'tolower($1) == "retry-after:" {
            sub(/\r$/, "", $2)
            if ($2 ~ /^[0-9]+([.][0-9]+)?([eE][+-]?[0-9]+)?$/ && $2 + 0 > 0) {
                seconds = $2 + 0.1
                printf "%.3f", (seconds < 60 ? seconds : 60)
            }
        }' "$headers")
        if [ -z "$delay" ]; then
            break
        fi
        printf 'Waiting %s seconds for the native API rate limit.\n' "$delay" >&2
        sleep "$delay"
    done
    printf '%s' "$status"
}
