#!/bin/sh
set -eu

destination=${1:?Pass the new message assets directory}
salt_file=${2:-}
source_root=$(CDPATH='' cd -- "$(dirname -- "$0")/../../.." && pwd)
tzdata_file=${ZULIP_NATIVE_TZDATA_FILE:-/usr/share/zoneinfo/tzdata.zi}
umask 077

if [ -e "$destination" ] || [ -L "$destination" ]; then
    echo "The message assets directory already exists" >&2
    exit 1
fi

staging=$(mktemp -d "$(dirname -- "$destination")/.zulip-message-assets.XXXXXX")
trap 'rm -rf -- "$staging"' EXIT

static="$staging/static/images"
install -d -m 755 "$staging/static" "$static" "$static/static_avatars" "$static/logo"
install -m 644 "$source_root/static/images/default-avatar.png" \
    "$source_root/static/images/unknown-user-avatar.png" "$static/"
install -m 644 "$source_root/static/images/logo/zulip-org-logo.svg" "$static/logo/"
install -D -m 644 "$source_root/static/images/interactive-bot/giphy/powered-by-giphy.png" \
    "$static/interactive-bot/giphy/powered-by-giphy.png"
for bot in emailgateway notification-bot welcome-bot; do
    install -m 644 "$source_root/static/images/static_avatars/$bot.png" "$static/static_avatars/"
done
install -m 600 "$source_root/rust-backend/staging/native/message-profile-lowercase.json" "$staging/lowercase.json"
install -m 600 "$tzdata_file" "$staging/tzdata.zi"

if [ -n "$salt_file" ]; then
    test -s "$salt_file"
    install -m 600 "$salt_file" "$staging/avatar-salt"
else
    salt=$(openssl rand -hex 32)
    printf '%s' "$salt" >"$staging/avatar-salt"
fi

cat >"$staging/policy.json" <<'JSON'
{
    "system_bot_emails": ["emailgateway@zulip.com", "notification-bot@zulip.com", "welcome-bot@zulip.com"],
    "welcome_email": "welcome-bot@zulip.com",
    "notification_email": "notification-bot@zulip.com",
    "gateway_email": "emailgateway@zulip.com",
    "gravatar_enabled": false,
    "gravatar_overrides": {},
    "default_avatar_uri": null,
    "static_url": "/static/",
    "upload": {"kind":"local"}
}
JSON

cat >"$staging/staticfiles.json" <<'JSON'
{
    "version": "1.1",
    "paths": {
        "images/default-avatar.png": "images/default-avatar.png",
        "images/unknown-user-avatar.png": "images/unknown-user-avatar.png",
        "images/static_avatars/emailgateway.png": "images/static_avatars/emailgateway.png",
        "images/static_avatars/notification-bot.png": "images/static_avatars/notification-bot.png",
        "images/static_avatars/welcome-bot.png": "images/static_avatars/welcome-bot.png"
    }
}
JSON

mv -T -n -- "$staging" "$destination"
if [ -d "$staging" ]; then
    echo "The message assets directory already exists" >&2
    exit 1
fi
