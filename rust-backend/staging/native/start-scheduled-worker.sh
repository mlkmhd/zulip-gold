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
case "${1:-}" in
    --receive-channel-email | --listen-channel-email | --poll-channel-email)
        if [ "$1" = --listen-channel-email ]; then
            install -m 400 -o nobody -g nogroup /run/secrets/channel-smtp-policy "$ZULIP_RUST_NATIVE_CHANNEL_SMTP_POLICY"
        elif [ "$1" = --poll-channel-email ]; then
            install -m 400 -o nobody -g nogroup /run/secrets/channel-imap-policy "$ZULIP_RUST_NATIVE_CHANNEL_IMAP_POLICY"
        fi
        if [ -n "${ZULIP_RUST_CHANNEL_EMAIL_ATTACHMENT_CONFIG:-}" ]; then
            install -m 400 -o nobody -g nogroup /opt/zulip/attachment-storage.json "$ZULIP_RUST_CHANNEL_EMAIL_ATTACHMENT_CONFIG"
        fi
        redis_token=$(read_access_token /run/secrets/password_redis_password)
        export ZULIP_RUST_REDIS_URL="redis://:$redis_token@auth-redis:6379/0"
        unset redis_token
        ;;
    --sync-ldap-names | --sync-ldap-profile-fields | --sync-ldap-account-status | --sync-ldap-avatars | --sync-ldap-emails | --sync-ldap-groups)
        install -m 400 -o nobody -g nogroup /run/secrets/browser-ldap-policy "$ZULIP_RUST_NATIVE_LDAP_POLICY"
        if [ "$1" = --sync-ldap-account-status ]; then
            export ZULIP_RUST_USER_SETTINGS_CACHE_MANIFEST="$ZULIP_RUST_SOFT_DEACTIVATION_CACHE_MANIFEST"
            install -m 400 -o nobody -g nogroup /run/secrets/session_key "$ZULIP_RUST_DJANGO_SECRET_KEY_FILE"
        elif [ "$1" = --sync-ldap-emails ] || [ "$1" = --sync-ldap-avatars ]; then
            export ZULIP_RUST_USER_SETTINGS_CACHE_MANIFEST="$ZULIP_RUST_SOFT_DEACTIVATION_CACHE_MANIFEST"
            export ZULIP_RUST_OWN_PROFILE_PILOT_DIR=/run/zulip-ldap-email-profile
            install -d -m 700 -o nobody -g nogroup "$ZULIP_RUST_OWN_PROFILE_PILOT_DIR"
            for file in policy.json avatar-salt lowercase.json tzdata.zi staticfiles.json; do
                install -m 600 -o nobody -g nogroup "/run/secrets/ldap-profile/$file" "$ZULIP_RUST_OWN_PROFILE_PILOT_DIR/$file"
            done
            ln -sfn /run/secrets/ldap-profile/static "$ZULIP_RUST_OWN_PROFILE_PILOT_DIR/static"
            if [ "$1" = --sync-ldap-avatars ]; then
                install -m 400 -o nobody -g nogroup /run/secrets/ldap-avatar-storage "$ZULIP_RUST_AVATAR_UPLOAD_CONFIG"
            fi
        elif [ "$1" != --sync-ldap-groups ]; then
            install -m 400 -o nobody -g nogroup /run/secrets/messaging-cache "$ZULIP_RUST_USER_SETTINGS_CACHE_MANIFEST"
        fi
        ;;
esac
exec setpriv --reuid=nobody --regid=nogroup --clear-groups /opt/zulip/zulip-scheduled-worker "${1:---watch-native}"
