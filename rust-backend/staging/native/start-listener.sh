#!/bin/sh
set -eu

if [ "${ZULIP_NATIVE_ROOT_BROWSER_AUTH:-1}" = 0 ]; then
    unset ZULIP_RUST_NATIVE_BROWSER_ORIGIN
fi

# shellcheck source=runtime-connections.sh
. /opt/zulip/runtime-connections.sh
configure_database_url zulip_listener /run/secrets/listener_password
if [ -n "${ZULIP_RUST_PASSWORD_API_KEY_CONFIG:-}" ] && [ -f /run/secrets/password_redis_password ]; then
    configure_activity_broker
    redis_token=$(read_access_token /run/secrets/password_redis_password)
    export ZULIP_RUST_REDIS_URL="redis://:$redis_token@auth-redis:6379/0"
    unset redis_token
fi
if [ -n "${ZULIP_RUST_HEALTH_ORIGIN:-}" ]; then
    export ZULIP_RUST_HEALTH_DATABASE_URL="$ZULIP_RUST_DATABASE_URL"
    export ZULIP_RUST_HEALTH_AMQP_URL="${ZULIP_RUST_AMQP_URL:?Readiness requires the activity broker}"
else
    unset ZULIP_RUST_HEALTH_ORIGIN
fi
export ZULIP_RUST_DJANGO_SECRET_KEY_FILE=/run/zulip-session-key
export ZULIP_LOCALE_DIR=/opt/zulip/locale
install -m 400 -o nobody -g nogroup /run/secrets/session_key "$ZULIP_RUST_DJANGO_SECRET_KEY_FILE"

if [ -n "${ZULIP_RUST_PASSWORD_API_KEY_CONFIG:-}" ]; then
    install -m 400 -o nobody -g nogroup "$ZULIP_RUST_PASSWORD_API_KEY_CONFIG" /run/zulip-password-auth.json
    export ZULIP_RUST_PASSWORD_API_KEY_CONFIG=/run/zulip-password-auth.json
fi

if [ -f /run/secrets/event_notice_secret ]; then
    export ZULIP_RUST_NATIVE_EVENTS_SECRET_FILE=/run/zulip-event-notice-secret
    install -m 400 -o nobody -g nogroup /run/secrets/event_notice_secret "$ZULIP_RUST_NATIVE_EVENTS_SECRET_FILE"
fi

if [ -f /run/secrets/messaging-cache ]; then
    install -m 400 -o nobody -g nogroup /run/secrets/messaging-cache /run/zulip-message-cache.json
fi

for manifest in native-onboarding realm-settings-cache avatar-storage user-create native-presence-read \
    invitation-email invitation-branding signup-disposable-domains realm-asset-policy realm-asset-upload \
    channel-icon-read channel-icon-upload thumbnail-readiness scim-reads browser-jwt-policy browser-handoff-policy \
    browser-oidc-policy browser-saml-policy browser-github-policy browser-gitlab-policy browser-google-policy browser-ldap-policy video-call-config message-summary push-test-policy bot-creation; do
    if [ -f "/run/secrets/$manifest" ]; then
        install -m 400 -o nobody -g nogroup "/run/secrets/$manifest" "/run/zulip-$manifest.json"
    fi
done

if [ -f /run/secrets/website-media-policy ]; then
    install -m 400 -o nobody -g nogroup /run/secrets/website-media-policy "$ZULIP_RUST_SCHEDULED_VIDEO_PROXY_CONFIG"
fi

if [ -n "${ZULIP_RUST_REALM_SUBDOMAIN_POLICY:-}" ]; then
    export ZULIP_RUST_REALM_SUBDOMAIN_HOST="${ZULIP_NATIVE_REALM_SUBDOMAIN_ORIGIN#https://}"
    install -m 400 -o nobody -g nogroup /run/secrets/realm-subdomain-policy "$ZULIP_RUST_REALM_SUBDOMAIN_POLICY"
fi

if [ -d /run/secrets/messaging-read ]; then
    profile=/run/zulip-message-profile
    install -d -m 700 -o nobody -g nogroup "$profile"
    for file in policy.json avatar-salt lowercase.json tzdata.zi staticfiles.json; do
        install -m 600 -o nobody -g nogroup "/run/secrets/messaging-read/$file" "$profile/$file"
    done
    install -m 600 -o nobody -g nogroup /run/secrets/native-directory "$profile/directory-options.json"
    ln -sfn /run/zulip-public-static "$profile/static"
fi

if [ -n "${ZULIP_RUST_NATIVE_ATTACHMENT_ROOT:-}" ]; then
    uploads=/opt/zulip/native-uploads
    install -d -m 711 -o nobody -g nogroup "$uploads"
    install -d -m 700 -o nobody -g nogroup "$uploads/files"
    install -d -m 755 -o nobody -g nogroup "$uploads/user_avatars"
    if [ ! -e "$uploads/.avatar-salt" ]; then
        install -m 400 -o nobody -g nogroup /run/zulip-message-profile/avatar-salt "$uploads/.avatar-salt"
    fi
    install -m 400 -o nobody -g nogroup "$uploads/.avatar-salt" /run/zulip-message-profile/avatar-salt
    install -m 400 -o nobody -g nogroup /opt/zulip/attachment-storage.json /run/zulip-attachment-storage.json
fi

exec setpriv --reuid=nobody --regid=nogroup --clear-groups /opt/zulip/zulip-http 127.0.0.1:9997
