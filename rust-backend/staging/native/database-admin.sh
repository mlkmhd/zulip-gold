#!/bin/sh
set -eu

export PGPASSWORD
PGPASSWORD=$(cat /run/secrets/database_password)
restore_attachment_site() (
    archive=$1
    uploads=/opt/zulip/native-uploads
    staging="$uploads/.restore-site"
    digest=$(sha256sum <"$archive" | cut -d ' ' -f1)
    test "${#digest}" = 64
    state=$("$0" installation-state)
    if [ -e "$staging/digest" ]; then
        if [ "$(cat "$staging/digest")" != "$digest" ]; then
            echo "Recover the original site archive to resume the interrupted restore" >&2
            exit 1
        fi
        if [ "$state" = initialized ]; then
            test -d "$uploads/files"
            rm -rf -- "$staging"
            exit 0
        fi
        rm -rf -- "$uploads/files" "$uploads/user_avatars" "$uploads/.avatar-salt"
    elif [ "$state" != empty ] || [ -n "$(find "$uploads" -mindepth 1 -maxdepth 1 ! -name '.restore-site' -print -quit)" ]; then
        echo "Site recovery requires an empty database and attachment volume" >&2
        exit 1
    fi
    rm -rf -- "$staging"
    install -d -m 700 -- "$staging"
    temporary=$(mktemp -d /backups/.site-restore.XXXXXX)
    trap 'rm -rf -- "$temporary"' EXIT
    /opt/zulip/zulip-db unpack-local-site "$archive" "$temporary/site"
    test -f "$temporary/site/database/toc.dat"
    test -d "$temporary/site/uploads"
    if [ -n "$(find "$temporary/site/uploads" -mindepth 1 -maxdepth 1 \
        ! -name files ! -name user_avatars ! -name .avatar-salt -print -quit)" ]; then
        echo "The archive includes files outside the native attachment store" >&2
        exit 1
    fi
    if [ -d "$temporary/site/uploads/files" ]; then
        cp -a -- "$temporary/site/uploads/files" "$staging/files"
    else
        install -d -m 700 -- "$staging/files"
    fi
    if [ -d "$temporary/site/uploads/user_avatars" ]; then
        test -f "$temporary/site/uploads/.avatar-salt"
        cp -a -- "$temporary/site/uploads/user_avatars" "$staging/user_avatars"
        install -m 400 -- "$temporary/site/uploads/.avatar-salt" "$staging/.avatar-salt"
    fi
    chown -R -- 65534:65534 "$staging/files"
    printf '%s\n' "$digest" >"$staging/digest"
    mv -T -- "$staging/files" "$uploads/files"
    if [ -d "$staging/user_avatars" ]; then
        chown -R -- 65534:65534 "$staging/user_avatars" "$staging/.avatar-salt"
        (
            cd -- "$staging/user_avatars"
            find . -regextype posix-extended -type f \
                \( -name '*.png' -o -regex '\./[0-9]+/emoji/images/[0-9a-f]{8}\.(avif|gif|jpe?g|webp)' \) \
                -exec chmod a+r -- {} +
        )
        mv -T -- "$staging/user_avatars" "$uploads/user_avatars"
        mv -T -- "$staging/.avatar-salt" "$uploads/.avatar-salt"
    fi
    sync -f -- "$uploads"
    /opt/zulip/zulip-db restore-empty "$temporary/site/database"
    rm -rf -- "$staging"
)

case "${1:-}" in
    backup-attachment-site)
        temporary=$(mktemp -d /backups/.site-backup.XXXXXX)
        trap 'rm -rf -- "$temporary"' EXIT
        /opt/zulip/zulip-db backup-site "$temporary/site.tar.gz" "$2" /opt/zulip/native-uploads
        cat -- "$temporary/site.tar.gz"
        ;;
    restore-attachment-site)
        restore_attachment_site "$2"
        ;;
    installation-state)
        exec psql -X -w -A -t --set=ON_ERROR_STOP=1 \
            --command="SELECT CASE WHEN to_regclass('zulip.zerver_realm') IS NULL THEN 'empty' ELSE 'initialized' END"
        ;;
    first-realm-state)
        exec psql -X -w -A -t --set=ON_ERROR_STOP=1 --set=owner="$2" --file=- <<'SQL'
SELECT CASE
    WHEN NOT EXISTS (SELECT FROM zulip.zerver_realm WHERE string_id = '') THEN 'missing'
    WHEN EXISTS (
        SELECT FROM zulip.zerver_userprofile AS u JOIN zulip.zerver_realm AS r ON r.id = u.realm_id
        WHERE r.string_id = '' AND u.role = 100 AND u.is_active
            AND NOT u.is_bot AND NOT u.is_mirror_dummy AND upper(u.delivery_email) = upper(:'owner')
    ) THEN 'installed'
    ELSE 'different'
END;
SQL
        ;;
    root-browser-enabled)
        exec psql -X -w -A -t --set=ON_ERROR_STOP=1 --set=realm="${2:-}" --file=- <<'SQL'
SELECT EXISTS (
    SELECT FROM zulip.zerver_realm WHERE string_id = :'realm' AND NOT deactivated
)::integer;
SQL
        ;;
    messaging-realm-urls)
        exec psql -X -w -A -t --set=ON_ERROR_STOP=1 --set=origin="$2" \
            --set=system_realm="${ZULIP_SYSTEM_BOT_REALM:-zulipinternal}" --file=- <<'SQL'
SELECT coalesce(jsonb_object_agg(id, CASE
    WHEN string_id = '' THEN :'origin'
    ELSE 'https://' || string_id || '.' || substr(:'origin', 9)
END), '{}'::jsonb)
FROM zulip.zerver_realm
WHERE NOT deactivated AND string_id <> :'system_realm'
    AND (string_id = '' OR string_id ~ '^[a-z0-9]([a-z0-9-]*[a-z0-9])?$');
SQL
        ;;
    configure-runtime)
        shift
        for capability in "$@"; do
            case "$capability" in
                scim-lifecycle | scim-profile-names | scim-profile-roles | scim-profile-emails | \
                    missed-mail | attachment-storage | scheduled-messaging | \
                    account-creation | welcome-delivery | public-signup | invitations | message-summary | push-test | bot-creation | digest-delivery | digest-enqueue | outgoing-webhooks | embedded-bots | website-previews | browser-two-factor | browser-ldap | ldap-avatars | browser-oidc | browser-saml | channel-email) ;;
                *)
                    printf 'Unknown runtime capability: %s\n' "$capability" >&2
                    exit 2
                    ;;
            esac
        done
        for operation in configure-listener configure-password-auth configure-browser-auth \
            configure-messaging-read configure-messaging-write configure-search-worker; do
            "$0" "$operation"
        done
        for capability in "$@"; do
            "$0" "configure-$capability"
        done
        ;;
    configure-channel-email)
        exec psql -X -w --single-transaction --set=ON_ERROR_STOP=1 --file=- <<'SQL'
CREATE TABLE IF NOT EXISTS zulip.native_channel_email_delivery (
    address_id bigint NOT NULL REFERENCES zulip.zerver_channelemailaddress(id) ON DELETE CASCADE,
    delivery_id varchar(128) NOT NULL,
    PRIMARY KEY (address_id, delivery_id)
);
GRANT INSERT ON zulip.native_channel_email_delivery TO zulip_listener;
CREATE TABLE IF NOT EXISTS zulip.native_notification_reply_delivery (
    address_id bigint NOT NULL REFERENCES zulip.zerver_missedmessageemailaddress(id) ON DELETE CASCADE,
    delivery_id varchar(128) NOT NULL,
    PRIMARY KEY (address_id, delivery_id)
);
GRANT INSERT ON zulip.native_notification_reply_delivery TO zulip_listener;
GRANT SELECT (id, email_token, message_id, user_profile_id, times_used), UPDATE (times_used),
    INSERT (message_id, user_profile_id, email_token, "timestamp", times_used)
    ON zulip.zerver_missedmessageemailaddress TO zulip_listener;
GRANT USAGE ON SEQUENCE zulip.zerver_missedmessageemailaddress_id_seq TO zulip_listener;
GRANT SELECT (id, realm_id, channel_id, email_token, creator_id, sender_id, deactivated),
    INSERT (realm_id, channel_id, email_token, creator_id, sender_id, deactivated, date_created)
    ON zulip.zerver_channelemailaddress TO zulip_listener;
GRANT USAGE ON SEQUENCE zulip.zerver_channelemailaddress_id_seq TO zulip_listener;
SQL
        ;;
    configure-missed-mail)
        exec psql -X -w --single-transaction --set=ON_ERROR_STOP=1 --file=- <<'SQL'
GRANT INSERT (user_profile_id, message_id, trigger, mentioned_user_group_id, scheduled_timestamp), UPDATE (scheduled_timestamp), DELETE
    ON zulip.zerver_scheduledmessagenotificationemail TO zulip_listener;
GRANT USAGE ON SEQUENCE zulip.zerver_scheduledmessagenotificationemail_id_seq TO zulip_listener;
SQL
        ;;
    configure-scheduled-messaging)
        exec psql -X -w --single-transaction --set=ON_ERROR_STOP=1 --file=- <<'SQL'
GRANT INSERT (sender_id, recipient_id, realm_id, sending_client_id, subject, content, rendered_content,
    scheduled_timestamp, request_timestamp, read_by_sender, delivery_type,
    delivered, failed, has_attachment, stream_id, reminder_target_message_id, reminder_note),
    UPDATE (recipient_id, sending_client_id, content, rendered_content, scheduled_timestamp,
    failure_message, failed, stream_id, subject, has_attachment, delivered, delivered_message_id),
    DELETE ON zulip.zerver_scheduledmessage TO zulip_listener;
GRANT SELECT (attachment_id, scheduledmessage_id), INSERT (attachment_id, scheduledmessage_id),
    DELETE ON zulip.zerver_attachment_scheduled_messages TO zulip_listener;
GRANT SELECT (id, path_id, owner_id, realm_id, is_realm_public, is_web_public, file_name, size, create_time),
    UPDATE (is_realm_public, is_web_public) ON zulip.zerver_attachment TO zulip_listener;
GRANT SELECT (path_id) ON zulip.zerver_imageattachment TO zulip_listener;
GRANT INSERT (attachment_id, message_id) ON zulip.zerver_attachment_messages TO zulip_listener;
GRANT SELECT (value, end_time, realm_id, property, subgroup) ON zulip.analytics_realmcount TO zulip_listener;
GRANT SELECT (user_profile_id, last_visit) ON zulip.zerver_useractivity TO zulip_listener;
SQL
        ;;
    configure-push-test)
        exec psql -X -w --single-transaction --set=ON_ERROR_STOP=1 --file=- <<'SQL'
GRANT UPDATE (push_token_id) ON zulip.zerver_device TO zulip_listener;
GRANT UPDATE (push_notifications_enabled, push_notifications_enabled_end_timestamp) ON zulip.zerver_realm TO zulip_listener;
GRANT SELECT (realm_id, property, subgroup, end_time, value),
    INSERT (realm_id, property, subgroup, end_time, value), UPDATE (value)
    ON zulip.analytics_realmcount TO zulip_listener;
GRANT USAGE ON SEQUENCE zulip.analytics_realmcount_id_seq TO zulip_listener;
SQL
        ;;
    configure-message-summary)
        exec psql -X -w --single-transaction --set=ON_ERROR_STOP=1 --file=- <<'SQL'
GRANT SELECT (user_id, property, subgroup, end_time, value),
    INSERT (user_id, realm_id, property, subgroup, end_time, value), UPDATE (value)
    ON zulip.analytics_usercount TO zulip_listener;
GRANT USAGE ON SEQUENCE zulip.analytics_usercount_id_seq TO zulip_listener;
SQL
        ;;
    configure-bot-creation)
        exec psql -X -w --single-transaction --set=ON_ERROR_STOP=1 --file=- <<'SQL'
GRANT INSERT ON zulip.zerver_userprofile TO zulip_listener;
GRANT USAGE ON SEQUENCE zulip.zerver_userprofile_id_seq TO zulip_listener;
GRANT SELECT ON zulip.zerver_realmuserdefault TO zulip_listener;
GRANT INSERT (name, base_url, token, interface, user_profile_id) ON zulip.zerver_service TO zulip_listener;
GRANT USAGE ON SEQUENCE zulip.zerver_service_id_seq TO zulip_listener;
GRANT INSERT (bot_profile_id, key, value) ON zulip.zerver_botconfigdata TO zulip_listener;
GRANT USAGE ON SEQUENCE zulip.zerver_botconfigdata_id_seq TO zulip_listener;
SQL
        ;;
    configure-ldap-avatars)
        exec psql -X -w --single-transaction --set=ON_ERROR_STOP=1 --file=- <<'SQL'
GRANT SELECT (avatar_hash), UPDATE (avatar_source, avatar_version, avatar_hash)
    ON zulip.zerver_userprofile TO zulip_listener;
SQL
        ;;
    configure-attachment-storage)
        exec psql -X -w --single-transaction --set=ON_ERROR_STOP=1 --file=- <<'SQL'
GRANT UPDATE (avatar_source, avatar_version) ON zulip.zerver_userprofile TO zulip_listener;
GRANT SELECT (attachment_id) ON zulip.zerver_attachment_scheduled_messages TO zulip_listener;
GRANT INSERT (attachment_id, message_id) ON zulip.zerver_attachment_messages TO zulip_listener;
GRANT SELECT (path_id) ON zulip.zerver_archivedattachment TO zulip_listener;
GRANT SELECT (id, path_id, owner_id, realm_id, is_realm_public, is_web_public, file_name, size, create_time, content_type),
    INSERT (file_name, path_id, owner_id, realm_id, create_time, size, content_type, is_realm_public, is_web_public),
    UPDATE (is_realm_public, is_web_public), DELETE ON zulip.zerver_attachment TO zulip_listener;
GRANT USAGE ON SEQUENCE zulip.zerver_attachment_id_seq TO zulip_listener;
GRANT SELECT (id, path_id, realm_id, content_type, original_width_px, original_height_px, frames, thumbnail_metadata),
    INSERT (path_id, realm_id, content_type, original_width_px, original_height_px, frames, thumbnail_metadata),
    UPDATE (id, thumbnail_metadata), DELETE ON zulip.zerver_imageattachment TO zulip_listener;
GRANT USAGE ON SEQUENCE zulip.zerver_imageattachment_id_seq TO zulip_listener;
GRANT SELECT (id, realm_id, rendered_content), UPDATE (rendered_content)
    ON zulip.zerver_archivedmessage TO zulip_listener;
GRANT SELECT (value, end_time, realm_id, property, subgroup) ON zulip.analytics_realmcount TO zulip_listener;
GRANT INSERT (realm_id, name, author_id, is_animated, deactivated), UPDATE (file_name, deactivated)
    ON zulip.zerver_realmemoji TO zulip_listener;
GRANT USAGE ON SEQUENCE zulip.zerver_realmemoji_id_seq TO zulip_listener;
GRANT UPDATE (icon_source, icon_version, logo_source, logo_version, night_logo_source, night_logo_version)
    ON zulip.zerver_realm TO zulip_listener;
GRANT UPDATE (icon_key) ON zulip.zerver_stream TO zulip_listener;
SQL
        ;;
    configure-digest-enqueue)
        exec psql -X -w --single-transaction --set=ON_ERROR_STOP=1 --file=- <<'SQL'
GRANT SELECT (user_profile_id, "end") ON zulip.zerver_useractivityinterval TO zulip_listener;
GRANT INSERT (realm_id, type, data, scheduled_timestamp) ON zulip.zerver_scheduledemail TO zulip_listener;
GRANT INSERT (scheduledemail_id, userprofile_id) ON zulip.zerver_scheduledemail_users TO zulip_listener;
GRANT USAGE ON SEQUENCE zulip.zerver_scheduledemail_id_seq, zulip.zerver_scheduledemail_users_id_seq TO zulip_listener;
GRANT SELECT (id, app_label, model) ON zulip.django_content_type TO zulip_listener;
GRANT INSERT (object_id, date_sent, confirmation_key, content_type_id, type, realm_id),
    SELECT (object_id, confirmation_key) ON zulip.confirmation_confirmation TO zulip_listener;
GRANT USAGE ON SEQUENCE zulip.confirmation_confirmation_id_seq TO zulip_listener;
SQL
        ;;
    configure-browser-ldap | configure-browser-oidc | configure-browser-saml)
        exec psql -X -w --single-transaction --set=ON_ERROR_STOP=1 --file=- <<'SQL'
GRANT SELECT (realm_id, user_id, external_auth_method_name, external_auth_id)
    ON zulip.zerver_externalauthid TO zulip_listener;
GRANT INSERT (date_created, realm_id, user_id, external_auth_method_name, external_auth_id)
    ON zulip.zerver_externalauthid TO zulip_listener;
GRANT USAGE ON SEQUENCE zulip.zerver_externalauthid_id_seq TO zulip_listener;
SQL
        ;;
    configure-website-previews)
        exec psql -X -w --single-transaction --set=ON_ERROR_STOP=1 --file=- <<'SQL'
CREATE TABLE IF NOT EXISTS zulip.native_website_preview (
    message_id integer PRIMARY KEY REFERENCES zulip.zerver_message(id) ON DELETE CASCADE,
    content text NOT NULL,
    urls text[] NOT NULL,
    version bigint NOT NULL DEFAULT 0,
    generation bigint GENERATED BY DEFAULT AS IDENTITY (SEQUENCE NAME zulip.native_website_preview_generation_seq),
    expires_at timestamptz NOT NULL DEFAULT statement_timestamp(),
    fallback_at timestamptz NOT NULL DEFAULT (statement_timestamp() + interval '1 minute'),
    notice text
);
CREATE INDEX IF NOT EXISTS native_website_preview_pending
    ON zulip.native_website_preview (expires_at, message_id);
GRANT SELECT, INSERT, UPDATE, DELETE ON zulip.native_website_preview TO zulip_listener;
GRANT USAGE ON SEQUENCE zulip.native_website_preview_generation_seq TO zulip_listener;
CREATE TABLE IF NOT EXISTS zulip.native_website_draft (
    user_id integer PRIMARY KEY REFERENCES zulip.zerver_userprofile(id) ON DELETE CASCADE,
    content text NOT NULL,
    html text NOT NULL,
    urls text[] NOT NULL,
    version bigint NOT NULL DEFAULT 0,
    generation bigint GENERATED BY DEFAULT AS IDENTITY (SEQUENCE NAME zulip.native_website_draft_generation_seq),
    cards text,
    sent boolean NOT NULL DEFAULT false,
    ready_at timestamptz NOT NULL DEFAULT statement_timestamp(),
    expires_at timestamptz NOT NULL DEFAULT (statement_timestamp() + interval '10 minutes')
);
ALTER TABLE zulip.native_website_draft ADD COLUMN IF NOT EXISTS images_enabled boolean NOT NULL DEFAULT false;
CREATE INDEX IF NOT EXISTS native_website_draft_pending
    ON zulip.native_website_draft (ready_at, user_id) WHERE NOT sent;
CREATE INDEX IF NOT EXISTS native_website_draft_expiration
    ON zulip.native_website_draft (expires_at, user_id);
GRANT SELECT, INSERT, UPDATE, DELETE ON zulip.native_website_draft TO zulip_listener;
GRANT USAGE ON SEQUENCE zulip.native_website_draft_generation_seq TO zulip_listener;
SQL
        ;;
    configure-outgoing-webhooks | configure-embedded-bots)
        exec psql -X -w --single-transaction --set=ON_ERROR_STOP=1 --file=- <<'SQL'
CREATE TABLE IF NOT EXISTS zulip.native_outgoing_webhook (
    message_id integer NOT NULL REFERENCES zulip.zerver_message(id) ON DELETE CASCADE,
    service_id bigint NOT NULL REFERENCES zulip.zerver_service(id) ON DELETE CASCADE,
    payload text NOT NULL,
    next_attempt timestamptz NOT NULL DEFAULT statement_timestamp(),
    handled boolean NOT NULL DEFAULT false,
    attempts smallint NOT NULL DEFAULT 0,
    reply text,
    PRIMARY KEY (message_id, service_id)
);
ALTER TABLE zulip.native_outgoing_webhook ADD COLUMN IF NOT EXISTS reply_widget text;
CREATE INDEX IF NOT EXISTS native_outgoing_webhook_pending
    ON zulip.native_outgoing_webhook (next_attempt, message_id, service_id) WHERE NOT handled;
GRANT SELECT, INSERT, UPDATE ON zulip.native_outgoing_webhook TO zulip_listener;
GRANT SELECT (id,user_profile_id,base_url,interface,token,name) ON zulip.zerver_service TO zulip_listener;
SQL
        ;;
    configure-digest-delivery)
        exec psql -X -w --single-transaction --set=ON_ERROR_STOP=1 --file=- <<'SQL'
GRANT SELECT (id, realm_id, type, address, data, scheduled_timestamp), UPDATE (scheduled_timestamp), DELETE
    ON zulip.zerver_scheduledemail TO zulip_listener;
GRANT SELECT (scheduledemail_id, userprofile_id), DELETE
    ON zulip.zerver_scheduledemail_users TO zulip_listener;
SQL
        ;;
    configure-welcome-delivery)
        exec psql -X -w --single-transaction --set=ON_ERROR_STOP=1 --file=- <<'SQL'
GRANT SELECT (id, realm_id, type, address, data, scheduled_timestamp),
    INSERT (realm_id, type, data, scheduled_timestamp), UPDATE (scheduled_timestamp), DELETE
    ON zulip.zerver_scheduledemail TO zulip_listener;
GRANT SELECT (scheduledemail_id, userprofile_id), INSERT (scheduledemail_id, userprofile_id), DELETE
    ON zulip.zerver_scheduledemail_users TO zulip_listener;
GRANT USAGE ON SEQUENCE zulip.zerver_scheduledemail_id_seq, zulip.zerver_scheduledemail_users_id_seq
    TO zulip_listener;
GRANT SELECT (id, app_label, model) ON zulip.django_content_type TO zulip_listener;
GRANT SELECT (object_id, content_type_id, type, realm_id, confirmation_key, expiry_date),
    INSERT (object_id, date_sent, confirmation_key, content_type_id, type, realm_id, expiry_date)
    ON zulip.confirmation_confirmation TO zulip_listener;
GRANT USAGE ON SEQUENCE zulip.confirmation_confirmation_id_seq TO zulip_listener;
SQL
        ;;
    configure-scim-lifecycle)
        exec psql -X -w --single-transaction --set=ON_ERROR_STOP=1 --file=- <<'SQL'
GRANT UPDATE (is_active) ON zulip.zerver_userprofile TO zulip_listener;
GRANT UPDATE (is_user_active) ON zulip.zerver_subscription TO zulip_listener;
GRANT UPDATE (subscriber_count) ON zulip.zerver_stream TO zulip_listener;
GRANT SELECT (id, referred_by_id, status)
    ON zulip.zerver_preregistrationuser TO zulip_listener;
GRANT SELECT (id, referred_by_id) ON zulip.zerver_multiuseinvite TO zulip_listener;
GRANT SELECT (id, app_label, model) ON zulip.django_content_type TO zulip_listener;
GRANT SELECT (id, content_type_id, object_id, expiry_date, type),
    UPDATE (expiry_date) ON zulip.confirmation_confirmation TO zulip_listener;
GRANT SELECT (id), UPDATE (scheduled_timestamp), DELETE
    ON zulip.zerver_scheduledemail TO zulip_listener;
GRANT SELECT (scheduledemail_id, userprofile_id), DELETE
    ON zulip.zerver_scheduledemail_users TO zulip_listener;
SQL
        ;;
    configure-scim-profile-names)
        exec psql -X -w --single-transaction --set=ON_ERROR_STOP=1 --file=- <<'SQL'
GRANT UPDATE (full_name) ON zulip.zerver_userprofile TO zulip_listener;
SQL
        ;;
    configure-scim-profile-roles)
        exec psql -X -w --single-transaction --set=ON_ERROR_STOP=1 --file=- <<'SQL'
GRANT UPDATE (role) ON zulip.zerver_userprofile TO zulip_listener;
SQL
        ;;
    configure-scim-profile-emails)
        exec psql -X -w --single-transaction --set=ON_ERROR_STOP=1 --file=- <<'SQL'
GRANT UPDATE (email, delivery_email) ON zulip.zerver_userprofile TO zulip_listener;
SQL
        ;;
    configure-account-creation)
        exec psql -X -w --single-transaction --set=ON_ERROR_STOP=1 --file=- <<'SQL'
GRANT INSERT ON zulip.zerver_userprofile TO zulip_listener;
GRANT USAGE ON SEQUENCE zulip.zerver_userprofile_id_seq TO zulip_listener;
GRANT SELECT ON zulip.zerver_realmuserdefault TO zulip_listener;
GRANT SELECT (email) ON zulip.zerver_preregistrationuser TO zulip_listener;
GRANT SELECT (type, address) ON zulip.zerver_scheduledemail TO zulip_listener;
SQL
        ;;
    configure-realm-import-activation)
        exec psql -X -w --single-transaction --set=ON_ERROR_STOP=1 --file=- <<'SQL'
GRANT SELECT (id, email, realm_id, status, created_user_id, realm_creation, is_realm_importer,
              invited_as, password_required, external_auth_id, include_realm_default_subscriptions),
    INSERT (email, full_name, full_name_validated, notify_referrer_on_join, invited_at,
            realm_creation, password_required, status, invited_as, include_realm_default_subscriptions,
            realm_id, is_realm_importer)
    ON zulip.zerver_preregistrationuser TO zulip_listener;
GRANT INSERT (object_id, date_sent, confirmation_key, content_type_id, type, realm_id, expiry_date)
    ON zulip.confirmation_confirmation TO zulip_listener;
GRANT USAGE ON SEQUENCE zulip.zerver_preregistrationuser_id_seq, zulip.confirmation_confirmation_id_seq
    TO zulip_listener;
SQL
        ;;
    configure-public-signup)
        exec psql -X -w --single-transaction --set=ON_ERROR_STOP=1 --file=- <<'SQL'
GRANT SELECT (id, string_id, created_realm_id, email, status, created_user_id, data_import_metadata),
    UPDATE (status, created_user_id, data_import_metadata)
    ON zulip.zerver_preregistrationrealm TO zulip_listener;
CREATE TABLE IF NOT EXISTS zulip.native_external_signup_invitation (
    signup_id bigint PRIMARY KEY REFERENCES zulip.zerver_preregistrationuser(id) ON DELETE CASCADE,
    invitation_id bigint NOT NULL REFERENCES zulip.zerver_preregistrationuser(id) ON DELETE CASCADE
);
GRANT SELECT (signup_id, invitation_id), INSERT (signup_id, invitation_id)
    ON zulip.native_external_signup_invitation TO zulip_listener;
GRANT SELECT (invited_at), INSERT (referred_by_id) ON zulip.zerver_preregistrationuser TO zulip_listener;
GRANT SELECT (id, app_label, model) ON zulip.django_content_type TO zulip_listener;
GRANT SELECT (id, email, realm_id, status, created_user_id, referred_by_id, multiuse_invite_id,
              realm_creation, password_required, invited_as, include_realm_default_subscriptions,
              external_auth_id, external_auth_method_name, is_realm_importer, notify_referrer_on_join, full_name, full_name_validated,
              welcome_message_custom_text),
    INSERT (email, full_name, full_name_validated, notify_referrer_on_join, invited_at,
            realm_creation, password_required, status, invited_as, include_realm_default_subscriptions,
            realm_id, is_realm_importer, multiuse_invite_id, external_auth_method_name, external_auth_id),
    UPDATE (status, created_user_id, full_name, full_name_validated)
    ON zulip.zerver_preregistrationuser TO zulip_listener;
GRANT SELECT (id, realm_id, type, content_type_id, object_id, expiry_date, confirmation_key),
    INSERT (object_id, date_sent, confirmation_key, content_type_id, type, realm_id, expiry_date),
    UPDATE (confirmation_key, date_sent, expiry_date) ON zulip.confirmation_confirmation TO zulip_listener;
GRANT USAGE ON SEQUENCE zulip.zerver_preregistrationuser_id_seq, zulip.confirmation_confirmation_id_seq
    TO zulip_listener;
GRANT SELECT (preregistrationuser_id, stream_id) ON
    zulip.zerver_preregistrationuser_streams TO zulip_listener;
GRANT INSERT (preregistrationuser_id, stream_id) ON
    zulip.zerver_preregistrationuser_streams TO zulip_listener;
GRANT USAGE ON SEQUENCE zulip.zerver_preregistrationuser_streams_id_seq TO zulip_listener;
GRANT SELECT (preregistrationuser_id) ON zulip.zerver_preregistrationuser_groups TO zulip_listener;
GRANT SELECT (id, realm_id, invited_as, include_realm_default_subscriptions, welcome_message_custom_text, status)
    ON zulip.zerver_multiuseinvite TO zulip_listener;
GRANT SELECT (multiuseinvite_id, stream_id) ON zulip.zerver_multiuseinvite_streams TO zulip_listener;
GRANT SELECT (multiuseinvite_id) ON zulip.zerver_multiuseinvite_groups TO zulip_listener;
GRANT SELECT (id), UPDATE (scheduled_timestamp), DELETE ON zulip.zerver_scheduledemail TO zulip_listener;
GRANT SELECT (scheduledemail_id), DELETE ON zulip.zerver_scheduledemail_users TO zulip_listener;
SQL
        ;;
    configure-invitations)
        exec psql -X -w --single-transaction --set=ON_ERROR_STOP=1 --file=- <<'SQL'
GRANT SELECT (invited_at), INSERT (referred_by_id, welcome_message_custom_text)
    ON zulip.zerver_preregistrationuser TO zulip_listener;
GRANT SELECT (referred_by_id), INSERT (referred_by_id, realm_id, invited_as,
    include_realm_default_subscriptions, welcome_message_custom_text, status), UPDATE (status)
    ON zulip.zerver_multiuseinvite TO zulip_listener;
GRANT USAGE ON SEQUENCE zulip.zerver_multiuseinvite_id_seq TO zulip_listener;
GRANT SELECT (date_sent) ON zulip.confirmation_confirmation TO zulip_listener;
GRANT INSERT (multiuseinvite_id, stream_id) ON zulip.zerver_multiuseinvite_streams TO zulip_listener;
GRANT USAGE ON SEQUENCE zulip.zerver_multiuseinvite_streams_id_seq TO zulip_listener;
GRANT INSERT (realm_id, property, subgroup, end_time, value), UPDATE (value)
    ON zulip.analytics_realmcount TO zulip_listener;
GRANT USAGE ON SEQUENCE zulip.analytics_realmcount_id_seq TO zulip_listener;
GRANT SELECT (id, realm_id, type, address, data, scheduled_timestamp),
    INSERT (realm_id, type, address, data, scheduled_timestamp), UPDATE (scheduled_timestamp), DELETE
    ON zulip.zerver_scheduledemail TO zulip_listener;
GRANT USAGE ON SEQUENCE zulip.zerver_scheduledemail_id_seq TO zulip_listener;
SQL
        ;;
    configure-search-worker)
        export SEARCH_DATABASE_PASSWORD
        SEARCH_DATABASE_PASSWORD=$(cat /run/secrets/search_database_password)
        if [ -z "$SEARCH_DATABASE_PASSWORD" ]; then
            echo "The search worker database password is empty" >&2
            exit 1
        fi
        exec psql -X -w --single-transaction --set=ON_ERROR_STOP=1 --file=- <<'SQL'
\getenv search_password SEARCH_DATABASE_PASSWORD
SELECT 'CREATE ROLE zulip_search LOGIN'
WHERE NOT EXISTS (SELECT FROM pg_roles WHERE rolname = 'zulip_search') \gexec
ALTER ROLE zulip_search PASSWORD :'search_password';
GRANT USAGE ON SCHEMA zulip TO zulip_search;
-- The worker locks queue rows and messages before indexing.
GRANT SELECT (id, message_id), UPDATE (message_id), DELETE
    ON zulip.fts_update_log TO zulip_search;
GRANT SELECT (id, subject, rendered_content), UPDATE (search_tsvector)
    ON zulip.zerver_message TO zulip_search;
SQL
        ;;
    root-realm-id)
        exec psql -X -w -A -t --set=ON_ERROR_STOP=1 \
            --command="SELECT id FROM zulip.zerver_realm WHERE string_id = ''"
        ;;
    configure-messaging-write)
        exec psql -X -w --single-transaction --set=ON_ERROR_STOP=1 --file=- <<'SQL'
ALTER FUNCTION zulip.append_to_fts_update_log()
    SET search_path = pg_catalog, zulip, pg_temp;
GRANT SELECT ON
    zulip.zerver_device, zulip.zerver_muteduser,
    zulip.zerver_pushdevicetoken, zulip.zerver_usergroup, zulip.zerver_userpresence
TO zulip_listener;
GRANT DELETE ON zulip.zerver_device, zulip.zerver_pushdevicetoken TO zulip_listener;
GRANT SELECT (id, app_label, model) ON zulip.django_content_type TO zulip_listener;
GRANT SELECT (object_id, content_type_id, type, realm_id, confirmation_key, expiry_date)
    ON zulip.confirmation_confirmation TO zulip_listener;
GRANT SELECT (id, realm_id, type), UPDATE (scheduled_timestamp), DELETE
    ON zulip.zerver_scheduledemail TO zulip_listener;
GRANT SELECT (scheduledemail_id, userprofile_id), DELETE
    ON zulip.zerver_scheduledemail_users TO zulip_listener;
GRANT UPDATE (api_key) ON zulip.zerver_userprofile TO zulip_listener;
GRANT INSERT (realm_id, user_profile_id, last_active_time, last_connected_time, last_update_id),
    UPDATE (last_active_time, last_connected_time, last_update_id)
    ON zulip.zerver_userpresence TO zulip_listener;
GRANT SELECT (realm_id, last_update_id), UPDATE (last_update_id)
    ON zulip.zerver_presencesequence TO zulip_listener;
GRANT SELECT ON zulip.zerver_attachment_messages, zulip.zerver_scheduledmessage,
    zulip.zerver_scheduledmessagenotificationemail, zulip.zerver_missedmessageemailaddress,
    zulip.zerver_onboardingusermessage TO zulip_listener;
GRANT INSERT (user_profile_id, realm_id, word), DELETE ON zulip.zerver_alertword TO zulip_listener;
GRANT USAGE ON SEQUENCE zulip.zerver_alertword_id_seq TO zulip_listener;
GRANT INSERT (user_profile_id, muted_user_id, date_muted), DELETE
    ON zulip.zerver_muteduser TO zulip_listener;
GRANT USAGE ON SEQUENCE zulip.zerver_muteduser_id_seq TO zulip_listener;
GRANT SELECT (id, name, realm_id, deactivated, file_name, author_id, is_animated)
    ON zulip.zerver_realmemoji TO zulip_listener;
GRANT SELECT (user_profile_id, id, name, base_url, interface, token)
    ON zulip.zerver_service TO zulip_listener;
GRANT SELECT (bot_profile_id, key, value) ON zulip.zerver_botconfigdata TO zulip_listener;
GRANT SELECT (id, bot_profile_id, key, value),
    INSERT (bot_profile_id, key, value), UPDATE (value), DELETE
    ON zulip.zerver_botstoragedata TO zulip_listener;
GRANT USAGE ON SEQUENCE zulip.zerver_botstoragedata_id_seq TO zulip_listener;
GRANT SELECT (user_id, onboarding_step), INSERT (user_id, onboarding_step, timestamp)
    ON zulip.zerver_onboardingstep TO zulip_listener;
GRANT USAGE ON SEQUENCE zulip.zerver_onboardingstep_id_seq TO zulip_listener;
GRANT SELECT (user_profile_id, client_id, timestamp, status_text, emoji_name, emoji_code, reaction_type),
    INSERT (user_profile_id, client_id, timestamp, status_text, emoji_name, emoji_code, reaction_type),
    UPDATE (client_id, timestamp, status_text, emoji_name, emoji_code, reaction_type)
    ON zulip.zerver_userstatus TO zulip_listener;
GRANT USAGE ON SEQUENCE zulip.zerver_userstatus_id_seq TO zulip_listener;
GRANT UPDATE (
    automatically_follow_topics_where_mentioned, color_scheme, default_language,
    display_emoji_reaction_users,
    enable_desktop_notifications, enable_digest_emails, enable_followed_topic_audible_notifications,
    enable_followed_topic_desktop_notifications, enable_followed_topic_email_notifications,
    enable_followed_topic_push_notifications, enable_followed_topic_wildcard_mentions_notify,
    enable_login_emails, enable_marketing_emails, enable_offline_email_notifications,
    enable_offline_push_notifications, enable_online_push_notifications, enable_sounds,
    enable_stream_audible_notifications, enable_stream_desktop_notifications,
    enable_stream_email_notifications, enable_stream_push_notifications, enter_sends,
    fluid_layout_width, hide_ai_features, high_contrast_mode, left_side_userlist,
    message_content_in_email_notifications, pm_content_in_desktop_notifications,
    receives_typing_notifications, send_private_typing_notifications, send_read_receipts,
    send_stream_typing_notifications, starred_message_counts, translate_emoticons,
    twenty_four_hour_time, web_calendar, web_escape_navigates_to_home_view, web_font,
    web_inbox_show_channel_folders, web_left_sidebar_show_avatars,
    web_left_sidebar_show_channel_folders, web_left_sidebar_unreads_count_summary,
    web_navigate_to_sent_message, web_suggest_update_timezone, web_ui_version,
    wildcard_mentions_notify
) ON zulip.zerver_userprofile TO zulip_listener;
-- Realm metadata writes lock the organization row before checking permissions.
GRANT UPDATE (
    allow_message_editing, avatar_changes_disabled, default_avatar_source, default_code_block_language,
    digest_emails_enabled, digest_weekday, disallow_disposable_email_addresses, email_changes_disabled,
    emails_restricted_to_domains, enable_guest_user_dm_warning, enable_guest_user_indicator,
    enable_read_receipts, enable_reaction_notifications, enable_spectator_access, expire_saved_messages,
    gif_rating_policy, media_preview_size, inline_image_preview, inline_url_embed_preview, invite_required,
    message_content_allowed_in_email_notifications, name, name_changes_disabled, require_e2ee_push_notifications,
    require_unique_names, send_channel_events_messages, send_welcome_emails, video_chat_provider,
    waiting_period_threshold, want_advertise_in_communities_directory,
    welcome_message_custom_text
) ON zulip.zerver_realm TO zulip_listener;
GRANT INSERT (modified_channel_folder_id) ON zulip.zerver_realmauditlog TO zulip_listener;
GRANT INSERT (realm_id, name, description, rendered_description, creator_id, date_created, "order", is_archived),
    UPDATE (name, description, rendered_description, "order", is_archived)
    ON zulip.zerver_channelfolder TO zulip_listener;
GRANT USAGE ON SEQUENCE zulip.zerver_channelfolder_id_seq TO zulip_listener;
GRANT INSERT (modified_user_group_id) ON zulip.zerver_realmauditlog TO zulip_listener;
GRANT INSERT (realm_id), UPDATE (realm_id), DELETE ON zulip.zerver_usergroup TO zulip_listener;
GRANT INSERT (usergroup_ptr_id, name, description, is_system_group, realm_id, creator_id, date_created,
    can_add_members_group_id, can_join_group_id, can_leave_group_id,
    can_manage_group_id, can_mention_group_id, can_remove_members_group_id),
    UPDATE (name, description, deactivated, can_add_members_group_id, can_join_group_id,
        can_leave_group_id, can_manage_group_id, can_mention_group_id, can_remove_members_group_id)
    ON zulip.zerver_namedusergroup TO zulip_listener;
GRANT INSERT (user_group_id, user_profile_id), DELETE ON zulip.zerver_usergroupmembership TO zulip_listener;
GRANT INSERT (supergroup_id, subgroup_id), DELETE ON zulip.zerver_groupgroupmembership TO zulip_listener;
GRANT USAGE ON SEQUENCE zulip.zerver_usergroup_id_seq, zulip.zerver_usergroupmembership_id_seq,
    zulip.zerver_groupgroupmembership_id_seq TO zulip_listener;
GRANT SELECT, INSERT (realm_id, domain, allow_subdomains), UPDATE (allow_subdomains), DELETE
    ON zulip.zerver_realmdomain TO zulip_listener;
GRANT SELECT, INSERT (realm_id, name, pygments_language, url_template), DELETE
    ON zulip.zerver_realmplayground TO zulip_listener;
GRANT INSERT (realm_id, pattern, url_template, "order", alternative_url_templates),
    UPDATE (pattern, url_template, "order"), DELETE ON zulip.zerver_realmfilter TO zulip_listener;
GRANT USAGE ON SEQUENCE zulip.zerver_realmdomain_id_seq, zulip.zerver_realmplayground_id_seq,
    zulip.zerver_realmfilter_id_seq TO zulip_listener;
GRANT SELECT ON zulip.zerver_defaultstreamgroup, zulip.zerver_defaultstreamgroup_streams TO zulip_listener;
GRANT INSERT (realm_id, stream_id), DELETE ON zulip.zerver_defaultstream TO zulip_listener;
GRANT INSERT (realm_id, name, description), UPDATE (name, description), DELETE
    ON zulip.zerver_defaultstreamgroup TO zulip_listener;
GRANT INSERT (defaultstreamgroup_id, stream_id), DELETE
    ON zulip.zerver_defaultstreamgroup_streams TO zulip_listener;
GRANT USAGE ON SEQUENCE zulip.zerver_defaultstream_id_seq, zulip.zerver_defaultstreamgroup_id_seq,
    zulip.zerver_defaultstreamgroup_streams_id_seq TO zulip_listener;
GRANT INSERT (realm_id, name, hint, field_type, field_data, "order", required, editable_by_user,
    display_in_profile_summary, use_for_user_matching),
    UPDATE (name, hint, "order", required, editable_by_user, display_in_profile_summary, use_for_user_matching),
    DELETE ON zulip.zerver_customprofilefield TO zulip_listener;
GRANT INSERT (user_profile_id, field_id, value, rendered_value), UPDATE (value, rendered_value), DELETE
    ON zulip.zerver_customprofilefieldvalue TO zulip_listener;
GRANT USAGE ON SEQUENCE zulip.zerver_customprofilefield_id_seq, zulip.zerver_customprofilefieldvalue_id_seq
    TO zulip_listener;
GRANT INSERT (timestamp, restored, restored_timestamp, type, realm_id, protect_from_deletion),
    SELECT (id) ON zulip.zerver_archivetransaction TO zulip_listener;
GRANT INSERT (id, type, subject, content, rendered_content, rendered_content_version, date_sent,
    last_edit_time, edit_history, has_attachment, has_image, has_link, sender_id,
    sending_client_id, realm_id, recipient_id, is_channel_message, archive_transaction_id),
    UPDATE (archive_transaction_id), SELECT (id, archive_transaction_id)
    ON zulip.zerver_archivedmessage TO zulip_listener;
GRANT INSERT (id, flags, message_id, user_profile_id), SELECT (id)
    ON zulip.zerver_archivedusermessage TO zulip_listener;
GRANT INSERT (id, emoji_name, emoji_code, reaction_type, message_id, user_profile_id), SELECT (id)
    ON zulip.zerver_archivedreaction TO zulip_listener;
GRANT INSERT (id, msg_type, content, message_id, sender_id), SELECT (id)
    ON zulip.zerver_archivedsubmessage TO zulip_listener;
GRANT DELETE ON zulip.zerver_message, zulip.zerver_usermessage, zulip.zerver_reaction,
    zulip.zerver_submessage TO zulip_listener;
GRANT INSERT (user_profile_id, message_id, emoji_name, emoji_code, reaction_type)
    ON zulip.zerver_reaction TO zulip_listener;
GRANT INSERT (message_id, sender_id, msg_type, content) ON zulip.zerver_submessage TO zulip_listener;
GRANT USAGE ON SEQUENCE zulip.zerver_reaction_id_seq, zulip.zerver_submessage_id_seq TO zulip_listener;
GRANT USAGE ON SEQUENCE zulip.zerver_archivetransaction_id_seq TO zulip_listener;
GRANT INSERT (message_id) ON zulip.fts_update_log TO zulip_listener;
GRANT INSERT (
    sender_id, recipient_id, realm_id, type, subject, content, rendered_content,
    rendered_content_version, date_sent, sending_client_id,
    has_attachment, has_image, has_link, is_channel_message
) ON zulip.zerver_message TO zulip_listener;
GRANT UPDATE (content, rendered_content, rendered_content_version, last_edit_time,
              edit_history, has_attachment, has_image, has_link)
    ON zulip.zerver_message TO zulip_listener;
GRANT INSERT (user_profile_id, message_id, flags) ON zulip.zerver_usermessage TO zulip_listener;
GRANT UPDATE (flags) ON zulip.zerver_usermessage TO zulip_listener;
GRANT SELECT (user_id, property, subgroup, end_time, value),
    INSERT (realm_id, user_id, property, subgroup, end_time, value), UPDATE (value)
    ON zulip.analytics_usercount TO zulip_listener;
GRANT USAGE ON SEQUENCE zulip.analytics_usercount_id_seq TO zulip_listener;
GRANT UPDATE (
    automatically_follow_topics_policy, automatically_follow_topics_where_mentioned,
    automatically_unmute_topics_in_muted_streams_policy, color_scheme,
    demote_inactive_streams, desktop_icon_count_display, display_emoji_reaction_users,
    email_address_visibility, email_notifications_batching_period_seconds, emojiset,
    enable_desktop_notifications, enable_digest_emails, enable_drafts_synchronization,
    enable_followed_topic_audible_notifications, enable_followed_topic_desktop_notifications,
    enable_followed_topic_email_notifications, enable_followed_topic_push_notifications,
    enable_followed_topic_wildcard_mentions_notify, enable_offline_email_notifications,
    enable_offline_push_notifications, enable_online_push_notifications, enable_sounds,
    enable_stream_audible_notifications, enable_stream_desktop_notifications,
    enable_stream_email_notifications, enable_stream_push_notifications, enter_sends,
    fluid_layout_width, hide_ai_features, high_contrast_mode, left_side_userlist,
    message_content_in_email_notifications, notification_sound,
    pm_content_in_desktop_notifications, presence_enabled,
    realm_name_in_email_notifications_policy, receives_typing_notifications,
    resolved_topic_notice_auto_read_policy, send_private_typing_notifications,
    send_read_receipts, send_stream_typing_notifications, starred_message_counts,
    translate_emoticons, twenty_four_hour_time, user_list_style, web_animate_image_previews,
    web_channel_default_view, web_escape_navigates_to_home_view, web_font_size_px,
    web_home_view, web_inbox_show_channel_folders, web_left_sidebar_show_channel_folders,
    web_left_sidebar_unreads_count_summary, web_line_height_percent,
    web_mark_read_on_scroll_policy, web_navigate_to_sent_message,
    web_stream_unreads_count_display_policy, web_suggest_update_timezone,
    wildcard_mentions_notify
) ON zulip.zerver_realmuserdefault TO zulip_listener;
GRANT SELECT (id, user_profile_id, title, content, date_created),
    INSERT (user_profile_id, realm_id, title, content, date_created), UPDATE (title, content), DELETE
    ON zulip.zerver_savedsnippet TO zulip_listener;
GRANT SELECT, INSERT (id, user_profile_id, recipient_id, topic, content, last_edit_time),
    UPDATE (recipient_id, topic, content, last_edit_time), DELETE ON zulip.zerver_draft TO zulip_listener;
GRANT SELECT (user_id, fragment, name, is_pinned), INSERT (user_id, fragment, name, is_pinned),
    UPDATE (name, is_pinned), DELETE ON zulip.zerver_navigationview TO zulip_listener;
GRANT INSERT (realm_id, acting_user_id, modified_user_id, modified_stream_id, event_type, event_time, extra_data, backfilled),
    SELECT (id) ON zulip.zerver_realmauditlog TO zulip_listener;
GRANT INSERT (name, date_created, deactivated, description, rendered_description, invite_only,
    history_public_to_subscribers, is_web_public, creator_id, realm_id, folder_id, topics_policy,
    default_push_notifications, can_add_subscribers_group_id, can_administer_channel_group_id,
    can_create_topic_group_id, can_delete_any_message_group_id, can_delete_own_message_group_id,
    can_move_messages_out_of_channel_group_id, can_move_messages_within_channel_group_id,
    can_remove_subscribers_group_id, can_send_message_group_id, can_subscribe_group_id,
    can_resolve_topics_group_id),
    UPDATE (first_message_id, is_recently_active, recipient_id, deactivated, folder_id,
        default_push_notifications, topics_policy, description, rendered_description)
    ON zulip.zerver_stream TO zulip_listener;
GRANT USAGE ON SEQUENCE zulip.zerver_stream_id_seq TO zulip_listener;
GRANT SELECT (realm_id, channel_id), UPDATE (deactivated) ON zulip.zerver_channelemailaddress TO zulip_listener;
GRANT SELECT (id, recipient_id) ON zulip.zerver_archivedmessage TO zulip_listener;
GRANT SELECT (archivedattachment_id, archivedmessage_id)
    ON zulip.zerver_archivedattachment_messages TO zulip_listener;
GRANT SELECT (id, realm_id, is_web_public), UPDATE (is_realm_public, is_web_public)
    ON zulip.zerver_archivedattachment TO zulip_listener;
GRANT INSERT (huddle_hash, group_size), UPDATE (recipient_id) ON zulip.zerver_huddle TO zulip_listener;
GRANT INSERT (type_id, type) ON zulip.zerver_recipient TO zulip_listener;
GRANT INSERT (recipient_id, user_profile_id, active, is_user_active, is_muted, color, pin_to_top,
        push_notifications),
    UPDATE (active, pin_to_top, color, is_muted, audible_notifications, desktop_notifications,
        email_notifications, push_notifications, wildcard_mentions_notify)
    ON zulip.zerver_subscription TO zulip_listener;
GRANT INSERT (event_last_message_id),
    SELECT (realm_id, event_type, event_time, modified_user_id, modified_stream_id, event_last_message_id)
    ON zulip.zerver_realmauditlog TO zulip_listener;
GRANT UPDATE (long_term_idle, last_active_message_id) ON zulip.zerver_userprofile TO zulip_listener;
GRANT UPDATE (subscriber_count) ON zulip.zerver_stream TO zulip_listener;
GRANT INSERT (user_profile_id, stream_id, recipient_id, topic_name, last_updated, visibility_policy),
    UPDATE (last_updated, visibility_policy), DELETE ON zulip.zerver_usertopic TO zulip_listener;
GRANT USAGE ON SEQUENCE
    zulip.fts_update_log_id_seq, zulip.zerver_draft_id_seq, zulip.zerver_huddle_id_seq,
    zulip.zerver_message_id_seq, zulip.zerver_navigationview_id_seq, zulip.zerver_realmauditlog_id_seq,
    zulip.zerver_recipient_id_seq,
    zulip.zerver_savedsnippet_id_seq, zulip.zerver_subscription_id_seq,
    zulip.zerver_usermessage_id_seq, zulip.zerver_userpresence_id_seq, zulip.zerver_usertopic_id_seq
TO zulip_listener;
SQL
        ;;
    configure-messaging-read)
        exec psql -X -w --single-transaction --set=ON_ERROR_STOP=1 --file=- <<'SQL'
GRANT SELECT ON
    zulip.analytics_streamcount, zulip.zerver_channelfolder, zulip.zerver_customprofilefield,
    zulip.zerver_customprofilefieldvalue, zulip.zerver_defaultstream, zulip.zerver_realmuserdefault,
    zulip.zerver_groupgroupmembership,
    zulip.zerver_huddle, zulip.zerver_message, zulip.zerver_namedusergroup, zulip.zerver_reaction,
    zulip.zerver_realmfilter, zulip.zerver_recipient, zulip.zerver_stream, zulip.zerver_submessage,
    zulip.zerver_subscription, zulip.zerver_usergroupmembership, zulip.zerver_usermessage,
    zulip.zerver_usertopic
TO zulip_listener;
SQL
        ;;
    configure-browser-auth)
        exec psql -X -w --single-transaction --set=ON_ERROR_STOP=1 --file=- <<'SQL'
GRANT UPDATE (third_party_api_state, last_login) ON zulip.zerver_userprofile TO zulip_listener;
GRANT SELECT (user_profile_id, query, last_visit) ON zulip.zerver_useractivity TO zulip_listener;
-- Revocation locks the session row before checking and deleting it.
GRANT INSERT (session_key, session_data, expire_date), UPDATE (expire_date), DELETE
    ON zulip.django_session TO zulip_listener;
SQL
        ;;
    configure-browser-two-factor)
        exec psql -X -w --single-transaction --set=ON_ERROR_STOP=1 --file=- <<'SQL'
GRANT SELECT (id,key,step,t0,digits,tolerance,drift,last_t,user_id,confirmed,name,
              throttling_failure_count,throttling_failure_timestamp),
    INSERT (name,user_id,confirmed,key,step,t0,digits,tolerance,drift,last_t,created_at,throttling_failure_count),
    UPDATE (key,confirmed,created_at,step,t0,digits,tolerance,last_t,drift,last_used_at,throttling_failure_count,throttling_failure_timestamp)
    ON zulip.otp_totp_totpdevice TO zulip_listener;
GRANT SELECT (id,user_id,confirmed,throttling_failure_count,throttling_failure_timestamp),
    INSERT (name,user_id,confirmed,created_at,throttling_failure_count),
    UPDATE (last_used_at,throttling_failure_count,throttling_failure_timestamp)
    ON zulip.otp_static_staticdevice TO zulip_listener;
GRANT SELECT (id,device_id,token), INSERT (device_id,token), DELETE
    ON zulip.otp_static_statictoken TO zulip_listener;
GRANT SELECT (created_at) ON zulip.otp_totp_totpdevice TO zulip_listener;
GRANT UPDATE (session_data) ON zulip.django_session TO zulip_listener;
GRANT USAGE ON SEQUENCE zulip.otp_totp_totpdevice_id_seq, zulip.otp_static_staticdevice_id_seq,
    zulip.otp_static_statictoken_id_seq TO zulip_listener;
GRANT SELECT (user_id,confirmed) ON zulip.two_factor_phonedevice TO zulip_listener;
GRANT DELETE ON zulip.otp_totp_totpdevice, zulip.otp_static_staticdevice,
    zulip.two_factor_phonedevice TO zulip_listener;
SQL
        ;;
    configure-password-auth)
        export ACTIVITY_DATABASE_PASSWORD
        ACTIVITY_DATABASE_PASSWORD=$(cat /run/secrets/activity_database_password)
        if [ -z "$ACTIVITY_DATABASE_PASSWORD" ]; then
            echo "The activity database password is empty" >&2
            exit 1
        fi
        exec psql -X -w --single-transaction --set=ON_ERROR_STOP=1 --file=- <<'SQL'
\getenv activity_password ACTIVITY_DATABASE_PASSWORD
SELECT 'CREATE ROLE zulip_activity LOGIN'
WHERE NOT EXISTS (SELECT FROM pg_roles WHERE rolname = 'zulip_activity') \gexec
ALTER ROLE zulip_activity PASSWORD :'activity_password';
GRANT SELECT ON zulip.zerver_realmauthenticationmethod, zulip.zerver_client TO zulip_listener;
GRANT UPDATE (password) ON zulip.zerver_userprofile TO zulip_listener;
GRANT INSERT (name) ON zulip.zerver_client TO zulip_listener;
GRANT USAGE ON SEQUENCE zulip.zerver_client_id_seq TO zulip_listener;
GRANT USAGE ON SCHEMA zulip TO zulip_activity;
GRANT SELECT (user_profile_id, client_id, query, count, last_visit),
      INSERT (user_profile_id, client_id, query, count, last_visit),
      UPDATE (count, last_visit) ON zulip.zerver_useractivity TO zulip_activity;
GRANT USAGE ON SEQUENCE zulip.zerver_useractivity_id_seq TO zulip_activity;
GRANT SELECT (id) ON zulip.zerver_userprofile TO zulip_activity;
GRANT SELECT (id, user_profile_id, start, "end"), INSERT (user_profile_id, start, "end"),
    UPDATE (start, "end") ON zulip.zerver_useractivityinterval TO zulip_activity;
GRANT USAGE ON SEQUENCE zulip.zerver_useractivityinterval_id_seq TO zulip_activity;
SQL
        ;;
    prepare-listener | configure-listener)
        export LISTENER_PASSWORD
        LISTENER_PASSWORD=$(cat /run/secrets/listener_password)
        if [ -z "$LISTENER_PASSWORD" ]; then
            echo "The listener database password is empty" >&2
            exit 1
        fi
        grant_permissions=false
        if [ "$1" = configure-listener ]; then
            grant_permissions=true
        fi
        exec psql -X -w --single-transaction --set=ON_ERROR_STOP=1 --set=grant_permissions="$grant_permissions" --file=- <<'SQL'
\getenv listener_password LISTENER_PASSWORD
SELECT 'CREATE ROLE zulip_listener LOGIN'
WHERE NOT EXISTS (SELECT FROM pg_roles WHERE rolname = 'zulip_listener') \gexec
ALTER ROLE zulip_listener PASSWORD :'listener_password';
\if :grant_permissions
GRANT USAGE ON SCHEMA zulip TO zulip_listener;
GRANT SELECT ON
    zulip.zerver_userprofile, zulip.zerver_realm, zulip.zerver_alertword, zulip.django_session
TO zulip_listener;
GRANT SELECT (id) ON zulip.django_migrations TO zulip_listener;
\endif
SQL
        ;;
    *)
        exec /opt/zulip/zulip-db "$@"
        ;;
esac
