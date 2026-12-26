#!/bin/sh
set -eu

# shellcheck source=runtime-connections.sh
. /opt/zulip/runtime-connections.sh
configure_activity_broker
export ZULIP_RUST_EVENT_NOTICE_SECRET
ZULIP_RUST_EVENT_NOTICE_SECRET=$(read_access_token /run/secrets/event_notice_secret)
exec setpriv --reuid=nobody --regid=nogroup --clear-groups /opt/zulip/zulip-event-notice-worker 9997
