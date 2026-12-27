#!/bin/sh
set -eu

. /run/zulip-connections.sh
configure_activity_broker
install -m 400 -o nobody -g nogroup /run/secrets/native_mail_configuration /run/zulip-mail.json
exec setpriv --reuid=nobody --regid=nogroup --clear-groups /opt/zulip/zulip-native-email-worker /run/zulip-mail.json
