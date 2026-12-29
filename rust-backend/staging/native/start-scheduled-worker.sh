#!/bin/sh
set -eu

# shellcheck source=runtime-connections.sh
. /opt/zulip/runtime-connections.sh
configure_database_url zulip_listener /run/secrets/listener_password
configure_activity_broker
if [ -n "${ZULIP_RUST_SOFT_DEACTIVATION_CACHE_MANIFEST:-}" ]; then
    install -m 400 -o nobody -g nogroup /run/secrets/realm-settings-cache "$ZULIP_RUST_SOFT_DEACTIVATION_CACHE_MANIFEST"
fi
if [ -n "${ZULIP_RUST_NATIVE_WEBSITE_MEDIA_POLICY:-}" ]; then
    install -m 400 -o nobody -g nogroup /run/secrets/website-media-policy "$ZULIP_RUST_NATIVE_WEBSITE_MEDIA_POLICY"
fi
exec setpriv --reuid=nobody --regid=nogroup --clear-groups /opt/zulip/zulip-scheduled-worker "${1:---watch-native}"
