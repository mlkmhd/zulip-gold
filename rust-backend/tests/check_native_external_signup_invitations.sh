# Source with the disposable OpenID Connect provider and native invitation writes enabled.
(
    set -Eeuo pipefail
    trap 'printf "Native external invitation fixture failed at line %s\n" "$LINENO" >&2' ERR
    query --set=owner="$owner" <<'SQL' | jq -er '"user = " + ((.email + ":" + .key) | @json)' >"$scratch/social-invite-auth"
SELECT json_build_object('email', u.delivery_email, 'key', u.api_key)
FROM zulip.zerver_userprofile u JOIN zulip.zerver_realm r ON u.realm_id=r.id
WHERE u.delivery_email=:'owner' AND r.string_id='';
SQL
    query -c "UPDATE zulip.zerver_realm SET invite_required=true WHERE string_id=''" >/dev/null
    for flavor in guest revoked; do
        invite=$(openssl rand 15 | base32 | tr 'A-Z' 'a-z')
        test "${#invite}" = 24
        id=$(query --set=owner="$owner" --set=invite="$invite" <<'SQL'
WITH created AS (
    INSERT INTO zulip.zerver_multiuseinvite
        (invited_as,include_realm_default_subscriptions,status,referred_by_id,realm_id)
    SELECT 600,false,0,u.id,r.id FROM zulip.zerver_userprofile u
    JOIN zulip.zerver_realm r ON r.id=u.realm_id
    WHERE r.string_id='' AND u.delivery_email=:'owner'
    RETURNING id,realm_id
), included AS (
    INSERT INTO zulip.zerver_multiuseinvite_streams (multiuseinvite_id,stream_id)
    SELECT i.id,s.id FROM created i JOIN LATERAL (
        SELECT id FROM zulip.zerver_stream
        WHERE realm_id=i.realm_id AND NOT invite_only AND NOT deactivated AND NOT is_web_public
        ORDER BY id LIMIT 1
    ) s ON true
)
INSERT INTO zulip.confirmation_confirmation
    (object_id,date_sent,confirmation_key,content_type_id,type,realm_id,expiry_date)
SELECT i.id,clock_timestamp(),:'invite',t.id,6,i.realm_id,clock_timestamp()+interval '1 hour'
FROM created i CROSS JOIN zulip.django_content_type t
WHERE t.app_label='zerver' AND t.model='multiuseinvite'
RETURNING object_id;
SQL
)
        [[ "$id" =~ ^[0-9]+$ ]]
        bash rust-backend/tests/check_native_browser_oidc.sh \
            "$ZULIP_NATIVE_BROWSER_ORIGIN" "$certificate" "$owner" "$oidc_fixture" \
            oidc social-invite "$invite" "$flavor" "$id" "$scratch/social-invite-auth"
    done
    test "$(query <<'SQL'
SELECT count(*) FROM zulip.zerver_userprofile u
JOIN zulip.zerver_preregistrationuser p ON p.created_user_id=u.id
JOIN zulip.zerver_preregistrationuser_streams configured ON configured.preregistrationuser_id=p.id
JOIN zulip.zerver_stream s ON s.id=configured.stream_id
JOIN zulip.zerver_subscription subscription ON subscription.recipient_id=s.recipient_id
    AND subscription.user_profile_id=u.id AND subscription.active
WHERE u.delivery_email='social-invite-guest@example.test' AND u.role=600 AND u.password LIKE '!%'
  AND NOT p.password_required AND NOT p.include_realm_default_subscriptions
  AND p.multiuse_invite_id IS NOT NULL;
SQL
)" = 1
    test "$(query -c "SELECT count(*) FROM zulip.zerver_userprofile WHERE delivery_email='social-invite-revoked@example.test'")" = 0
    for flavor in guest revoked; do
        invite=$(openssl rand 15 | base32 | tr 'A-Z' 'a-z')
        guest_email="social-email-invite-$flavor@example.test"
        id=$(query --set=owner="$owner" --set=invite="$invite" --set=email="$guest_email" <<'SQL'
WITH created AS (
    INSERT INTO zulip.zerver_preregistrationuser
        (email,full_name,full_name_validated,notify_referrer_on_join,invited_at,realm_creation,
         password_required,status,invited_as,include_realm_default_subscriptions,referred_by_id,realm_id,is_realm_importer)
    SELECT :'email','',false,false,clock_timestamp(),false,true,0,600,false,u.id,r.id,false
    FROM zulip.zerver_userprofile u JOIN zulip.zerver_realm r ON r.id=u.realm_id
    WHERE r.string_id='' AND u.delivery_email=:'owner'
    RETURNING id,realm_id
), included AS (
    INSERT INTO zulip.zerver_preregistrationuser_streams (preregistrationuser_id,stream_id)
    SELECT i.id,s.id FROM created i JOIN LATERAL (
        SELECT id FROM zulip.zerver_stream
        WHERE realm_id=i.realm_id AND NOT invite_only AND NOT deactivated AND NOT is_web_public
        ORDER BY id LIMIT 1
    ) s ON true
)
INSERT INTO zulip.confirmation_confirmation
    (object_id,date_sent,confirmation_key,content_type_id,type,realm_id,expiry_date)
SELECT i.id,clock_timestamp(),:'invite',t.id,2,i.realm_id,clock_timestamp()+interval '1 hour'
FROM created i CROSS JOIN zulip.django_content_type t
WHERE t.app_label='zerver' AND t.model='preregistrationuser'
RETURNING object_id;
SQL
)
        [[ "$id" =~ ^[0-9]+$ ]]
        bash rust-backend/tests/check_native_browser_oidc.sh \
            "$ZULIP_NATIVE_BROWSER_ORIGIN" "$certificate" "$owner" "$oidc_fixture" \
            oidc email-invite "$invite" "$flavor" "$id" "$scratch/social-invite-auth"
    done
    test "$(query <<'SQL'
SELECT count(*) FROM zulip.zerver_userprofile u
JOIN zulip.zerver_preregistrationuser p ON p.created_user_id=u.id
JOIN zulip.native_external_signup_invitation source ON source.signup_id=p.id
JOIN zulip.zerver_preregistrationuser invite ON invite.id=source.invitation_id
JOIN zulip.zerver_preregistrationuser_streams configured ON configured.preregistrationuser_id=p.id
JOIN zulip.zerver_stream s ON s.id=configured.stream_id
JOIN zulip.zerver_subscription subscription ON subscription.recipient_id=s.recipient_id
    AND subscription.user_profile_id=u.id AND subscription.active
WHERE u.delivery_email='social-email-invite-guest@example.test' AND u.role=600 AND u.password LIKE '!%'
  AND NOT p.password_required AND NOT p.include_realm_default_subscriptions AND invite.status=2
  AND invite.referred_by_id=p.referred_by_id AND p.referred_by_id IS NOT NULL;
SQL
)" = 1
    test "$(query -c "SELECT count(*) FROM zulip.zerver_userprofile WHERE delivery_email='social-email-invite-revoked@example.test'")" = 0
    query -c "UPDATE zulip.zerver_realm SET invite_required=false WHERE string_id=''" >/dev/null
)
