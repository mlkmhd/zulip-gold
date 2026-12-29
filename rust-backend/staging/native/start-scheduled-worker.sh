#!/bin/sh
set -eu

# shellcheck source=runtime-connections.sh
. /opt/zulip/runtime-connections.sh
configure_database_url zulip_listener /run/secrets/listener_password
configure_activity_broker
if [ -n "${ZULIP_RUST_SOFT_DEACTIVATION_CACHE_MANIFEST:-}" ]; then
    install -m 400 -o nobody -g nogroup /run/secrets/realm-settings-cache "$ZULIP_RUST_SOFT_DEACTIVATION_CACHE_MANIFEST"
fi
if [ -n "${ZULIP_RUST_ALERT_WORD_LOWERCASE_FILE:-}" ]; then
    install -m 400 -o nobody -g nogroup /run/secrets/message-profile-lowercase "$ZULIP_RUST_ALERT_WORD_LOWERCASE_FILE"
fi
if [ -n "${ZULIP_RUST_NATIVE_WEBSITE_MEDIA_POLICY:-}" ]; then
    install -m 400 -o nobody -g nogroup /run/secrets/website-media-policy "$ZULIP_RUST_NATIVE_WEBSITE_MEDIA_POLICY"
fi
if [ "${1:-}" = --sync-ldap-names ] || [ "${1:-}" = --sync-ldap-profile-fields ]; then
    install -m 400 -o nobody -g nogroup /run/secrets/browser-ldap-policy "$ZULIP_RUST_NATIVE_LDAP_POLICY"
    install -m 400 -o nobody -g nogroup /run/secrets/messaging-cache "$ZULIP_RUST_USER_SETTINGS_CACHE_MANIFEST"
fi
exec setpriv --reuid=nobody --regid=nogroup --clear-groups /opt/zulip/zulip-scheduled-worker "${1:---watch-native}"
