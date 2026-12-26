#!/bin/sh
set -eu

# shellcheck source=runtime-connections.sh
. /opt/zulip/runtime-connections.sh
configure_database_url zulip_listener /run/secrets/listener_password
configure_activity_broker
exec setpriv --reuid=nobody --regid=nogroup --clear-groups /opt/zulip/zulip-scheduled-worker --watch-native
