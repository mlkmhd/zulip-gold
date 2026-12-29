# Sourced after the existing scheduled mail fixtures have finished.
(
    set -Eeuo pipefail
    trap 'printf "Weekly digest fixture failed at line %s\n" "$LINENO" >&2' ERR
    digest_channel=$(query --set=owner="$owner" <<'SQL'
BEGIN;
WITH template AS (
    SELECT channel.* FROM zulip.zerver_stream channel JOIN zulip.zerver_userprofile owner
        ON owner.realm_id = channel.realm_id AND owner.delivery_email = :'owner'
    WHERE channel.name = 'general' AND NOT channel.deactivated
)
INSERT INTO zulip.zerver_stream
SELECT fixture.* FROM template CROSS JOIN LATERAL
    jsonb_populate_record(NULL::zulip.zerver_stream, to_jsonb(template) || jsonb_build_object(
        'id', nextval('zulip.zerver_stream_id_seq'), 'name', 'Native weekly digest fixture',
        'date_created', clock_timestamp(), 'recipient_id', NULL, 'first_message_id', NULL, 'subscriber_count', 0
    )) fixture;
WITH recipient AS (
    INSERT INTO zulip.zerver_recipient (type, type_id)
    SELECT 2, id FROM zulip.zerver_stream WHERE name = 'Native weekly digest fixture' AND recipient_id IS NULL
    RETURNING id, type_id
)
UPDATE zulip.zerver_stream channel SET recipient_id = recipient.id
FROM recipient WHERE channel.id = recipient.type_id RETURNING channel.id;
COMMIT;
SQL
    )
    test -n "$digest_channel"
    french_locale="$ZULIP_NATIVE_FILES/locale/fr/LC_MESSAGES"
    install -d -m 755 "$ZULIP_NATIVE_FILES/locale/fr" "$french_locale"
    msgfmt --check-format -o "$french_locale/django.mo" "$repository/locale/fr/LC_MESSAGES/django.po"
    chmod 644 "$french_locale/django.mo"
    previous=$(query -c "SELECT jsonb_build_array(digest_emails_enabled, digest_weekday,
        message_content_allowed_in_email_notifications) FROM zulip.zerver_realm WHERE string_id=''")
    query --set=owner="$owner" --set=digest_channel="$digest_channel" <<'SQL'
UPDATE zulip.zerver_realm SET digest_emails_enabled = true, message_content_allowed_in_email_notifications = true,
    digest_weekday = extract(isodow FROM statement_timestamp() AT TIME ZONE 'UTC') - 1 WHERE string_id='';
WITH inserted AS (
    INSERT INTO zulip.zerver_userprofile
    SELECT account.* FROM zulip.zerver_userprofile AS owner
    CROSS JOIN (VALUES ('eligible', false, true), ('active', false, true), ('rich', true, true),
        ('disabled', false, false), ('french', false, true), ('frenchrich', true, true),
        ('unconfigured', false, true))
        AS fixture(email, show_content, enabled)
    CROSS JOIN LATERAL jsonb_populate_record(NULL::zulip.zerver_userprofile, to_jsonb(owner) || jsonb_build_object(
        'id', nextval('zulip.zerver_userprofile_id_seq'), 'uuid', gen_random_uuid(), 'recipient_id', NULL,
        'email', 'weekly-digest-' || fixture.email || '@example.test',
        'delivery_email', 'weekly-digest-' || fixture.email || '@example.test',
        'api_key', replace(gen_random_uuid()::text, '-', ''), 'role', 400, 'is_superuser', false,
        'message_content_in_email_notifications', fixture.show_content, 'enable_digest_emails', fixture.enabled,
        'default_language', CASE WHEN fixture.email IN ('french', 'frenchrich') THEN 'fr' WHEN fixture.email='unconfigured' THEN 'eo' ELSE 'en' END)) AS account
    WHERE owner.delivery_email = :'owner' RETURNING id, delivery_email
)
INSERT INTO zulip.zerver_useractivityinterval (user_profile_id, start, "end")
SELECT id, now() - interval '1 minute', now() FROM inserted WHERE delivery_email = 'weekly-digest-active@example.test';
INSERT INTO zulip.zerver_subscription (active,is_user_active,is_muted,color,pin_to_top,recipient_id,user_profile_id)
SELECT true,true,false,'#76ce90',false,channel.recipient_id,u.id
FROM zulip.zerver_userprofile u JOIN zulip.zerver_stream channel ON channel.realm_id=u.realm_id
WHERE u.delivery_email IN ('weekly-digest-rich@example.test', 'weekly-digest-frenchrich@example.test')
    AND channel.id=:'digest_channel';
INSERT INTO zulip.zerver_message (type, subject, content, rendered_content, rendered_content_version,
    date_sent, has_attachment, has_image, has_link, sender_id, sending_client_id, realm_id, recipient_id, is_channel_message)
SELECT 2, 'Digest topic fixture', example.content, '', 1, now() - interval '1 minute',
    false,false,false,sender.id,client.id,channel.realm_id,channel.recipient_id,true
FROM zulip.zerver_stream channel JOIN zulip.zerver_userprofile sender
    ON sender.realm_id=channel.realm_id AND sender.delivery_email=:'owner'
CROSS JOIN zulip.zerver_client client
CROSS JOIN (VALUES ('The public topic excerpt is included.'),
    (E'~~~spoiler\nThe digest must never reveal this spoiler.\n~~~')) AS example(content)
WHERE channel.id=:'digest_channel' AND client.name='website';
SQL
    export ZULIP_NATIVE_ENABLE_DIGEST_ENQUEUE=1
    COMPOSE_FILE+=:rust-backend/staging/native/compose.digest-enqueue.yaml
    native start
    digest_body() {
        awk -v recipient="To: <$1>" '
            /^From: / { selected=0; content=0 }
            $0 == recipient { selected=1 }
            selected && /^$/ { content=1; next }
            content { print }
        ' "$scratch/native-weekly-digest-mail" | base64 -d
    }

    for _ in {1..30}; do
        docker logs "$relay" | tr -d '\r' > "$scratch/native-weekly-digest-mail"
        if [ "$(grep -Ec '^To: <weekly-digest-[a-z]+@example\.test>$' "$scratch/native-weekly-digest-mail")" = 4 ] &&
            body=$(digest_body weekly-digest-rich@example.test 2>/dev/null) &&
            french_body=$(digest_body weekly-digest-french@example.test 2>/dev/null) &&
            french_rich=$(digest_body weekly-digest-frenchrich@example.test 2>/dev/null) &&
            grep -Fq '/accounts/unsubscribe/digest/' <<< "$body" &&
            grep -Fq '/accounts/unsubscribe/digest/' <<< "$french_body" &&
            grep -Fq '/accounts/unsubscribe/digest/' <<< "$french_rich"; then
            break
        fi
        sleep 1
    done
    test "$(grep -Ec '^To: <weekly-digest-[a-z]+@example\.test>$' "$scratch/native-weekly-digest-mail")" = 4
    grep -Fxq 'To: <weekly-digest-eligible@example.test>' "$scratch/native-weekly-digest-mail"
    test "$(query <<'SQL'
SELECT count(*) = 4 AND bool_and(u.delivery_email IN (
    'weekly-digest-eligible@example.test', 'weekly-digest-rich@example.test',
    'weekly-digest-french@example.test', 'weekly-digest-frenchrich@example.test'))
FROM zulip.zerver_realmauditlog audit JOIN zulip.zerver_userprofile u ON u.id = audit.modified_user_id
WHERE audit.event_type = 133 AND u.delivery_email LIKE 'weekly-digest-%@example.test';
SQL
    )" = t
    test "$(query <<'SQL'
SELECT count(*) = 4 AND bool_and(u.delivery_email IN (
    'weekly-digest-eligible@example.test', 'weekly-digest-rich@example.test',
    'weekly-digest-french@example.test', 'weekly-digest-frenchrich@example.test')
    AND length(confirmation.confirmation_key) = 40 AND confirmation.expiry_date IS NULL)
FROM zulip.confirmation_confirmation confirmation JOIN zulip.zerver_userprofile u ON u.id = confirmation.object_id
WHERE confirmation.type = 4 AND u.delivery_email LIKE 'weekly-digest-%@example.test';
SQL
    )" = t
    body=$(digest_body weekly-digest-rich@example.test)
    grep -Fq 'The public topic excerpt is included.' <<< "$body"
    grep -Fq 'Open Zulip to see the spoiler content' <<< "$body"
    if grep -Fq 'The digest must never reveal this spoiler.' <<< "$body"; then exit 1; fi
    french_body=$(digest_body weekly-digest-french@example.test)
    grep -Fq 'Ce courriel ne contient pas le contenu du message' <<< "$french_body"
    grep -Fq 'Se désinscrire des résumés par courriel' <<< "$french_body"
    french_rich=$(digest_body weekly-digest-frenchrich@example.test)
    grep -Fq 'The public topic excerpt is included.' <<< "$french_rich"
    grep -Fq 'Ouvrez Zulip pour afficher le contenu masqué' <<< "$french_rich"
    grep -Fq 'Se désinscrire des résumés par courriel' <<< "$french_rich"
    if grep -Fq 'The digest must never reveal this spoiler.' <<< "$french_rich"; then exit 1; fi
    docker compose restart mail-worker >/dev/null
    for _ in {1..20}; do
        if [ "$(docker compose logs --no-color mail-worker | grep -Fc 'Consuming native_transactional_email')" -ge 2 ]; then break; fi
        sleep 1
    done
    docker logs "$relay" | tr -d '\r' > "$scratch/native-weekly-digest-mail"
    test "$(grep -Ec '^To: <weekly-digest-[a-z]+@example\.test>$' "$scratch/native-weekly-digest-mail")" = 4
    query --set=previous="$previous" --set=digest_channel="$digest_channel" <<'SQL'
UPDATE zulip.zerver_realm SET
    digest_emails_enabled = (:'previous'::jsonb->>0)::boolean,
    digest_weekday = (:'previous'::jsonb->>1)::integer,
    message_content_allowed_in_email_notifications = (:'previous'::jsonb->>2)::boolean
WHERE string_id='';
DELETE FROM zulip.zerver_realmauditlog WHERE modified_user_id IN
    (SELECT id FROM zulip.zerver_userprofile WHERE delivery_email LIKE 'weekly-digest-%@example.test');
DELETE FROM zulip.confirmation_confirmation WHERE type = 4 AND object_id IN
    (SELECT id FROM zulip.zerver_userprofile WHERE delivery_email LIKE 'weekly-digest-%@example.test');
DELETE FROM zulip.zerver_useractivityinterval WHERE user_profile_id IN
    (SELECT id FROM zulip.zerver_userprofile WHERE delivery_email LIKE 'weekly-digest-%@example.test');
DELETE FROM zulip.zerver_subscription WHERE user_profile_id IN
    (SELECT id FROM zulip.zerver_userprofile WHERE delivery_email LIKE 'weekly-digest-%@example.test');
DELETE FROM zulip.zerver_message WHERE subject = 'Digest topic fixture'
    AND recipient_id=(SELECT recipient_id FROM zulip.zerver_stream WHERE id=:'digest_channel');
DELETE FROM zulip.zerver_userprofile WHERE delivery_email LIKE 'weekly-digest-%@example.test';
SQL
    printf 'Native weekly digests selected eligible English and French accounts and redacted spoiler content.\n'
)
