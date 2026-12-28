#!/bin/sh
set -eu

. /run/zulip-connections.sh
configure_activity_broker
if [ "${ZULIP_RUST_NATIVE_WELCOME_DELIVERY:-0}" = 1 ] ||
    [ "${ZULIP_RUST_NATIVE_INVITATION_REMINDERS:-0}" = 1 ] ||
    [ "${ZULIP_RUST_NATIVE_MISSED_EMAIL:-0}" = 1 ] || [ "${ZULIP_RUST_NATIVE_DIGEST_DELIVERY:-0}" = 1 ]; then
    configure_database_url zulip_listener /run/secrets/listener_password
fi
install -m 400 -o nobody -g nogroup /run/secrets/native_mail_configuration /run/zulip-mail.json
exec setpriv --reuid=nobody --regid=nogroup --clear-groups /opt/zulip/zulip-native-email-worker /run/zulip-mail.json
