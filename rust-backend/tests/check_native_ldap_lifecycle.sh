# Sourced after creating the linked users in the disposable LDAP directory.
(
    set -Eeuo pipefail
    trap 'printf "Native LDAP account status fixture failed at line %s\n" "$LINENO" >&2' ERR
    enabled_email=ldap-fixture@example.test
    disabled_email=status-disabled@example.test
    enabled_id=$(query --set=email="$enabled_email" <<'SQL'
SELECT id FROM zulip.zerver_userprofile WHERE delivery_email=:'email' AND is_active;
SQL
)
    disabled_id=$(query --set=email="$disabled_email" <<'SQL'
SELECT id FROM zulip.zerver_userprofile WHERE delivery_email=:'email' AND is_active;
SQL
)
    test -n "$enabled_id" && test -n "$disabled_id"
    query --set=owner="$owner" --set=profile="$disabled_id" <<'SQL'
UPDATE zulip.zerver_userprofile account SET password=owner.password
FROM zulip.zerver_userprofile owner
WHERE account.id=:profile AND owner.delivery_email=:'owner' AND owner.realm_id=account.realm_id;
SQL
    query --set=owner="$owner" <<'SQL' | jq -er '"user = " + ((.email + ":" + .key) | @json)' >"$scratch/ldap-lifecycle-auth"
SELECT json_build_object('email', account.delivery_email, 'key', account.api_key)
FROM zulip.zerver_userprofile account JOIN zulip.zerver_realm realm ON account.realm_id=realm.id
WHERE account.delivery_email=:'owner' AND realm.string_id='';
SQL
    request() {
        local expected=$1 url=$2 status
        shift 2
        status=$(native_test_request "$scratch/ldap-lifecycle-headers" "$scratch/ldap-lifecycle-body" \
            --silent --show-error --max-time 35 --noproxy '*' --cacert "$certificate" \
            --resolve "$ZULIP_NATIVE_HOST:$ZULIP_NATIVE_HTTPS_PORT:127.0.0.1" \
            "$@" "$ZULIP_NATIVE_BROWSER_ORIGIN$url")
        test "$status" = "$expected"
    }
    cookies=(--cookie "$scratch/ldap-lifecycle-cookies" --cookie-jar "$scratch/ldap-lifecycle-cookies")
    : >"$scratch/ldap-lifecycle-cookies"
    request 200 /accounts/login/ "${cookies[@]}"
    token=$(sed -n 's/.*name="csrfmiddlewaretoken" value="\([A-Za-z0-9]*\)".*/\1/p' "$scratch/ldap-lifecycle-body")
    test "${#token}" = 64
    printf '%s' "$(cat "$password")" | request 302 /accounts/login/ "${cookies[@]}" \
        --header "Origin: $ZULIP_NATIVE_BROWSER_ORIGIN" --data-urlencode "username=$disabled_email" \
        --data-urlencode "csrfmiddlewaretoken=$token" --data-urlencode 'password@-'
    session_key=$(awk '$6 == "__Host-zulip-session" { print $7 }' "$scratch/ldap-lifecycle-cookies")
    test -n "$session_key"

    request 200 /api/v1/register --config "$scratch/ldap-lifecycle-auth" \
        --data-urlencode 'event_types=["realm_user"]'
    queue=$(jq -er '.queue_id | strings' "$scratch/ldap-lifecycle-body")
    cursor=$(jq -er '.last_event_id | numbers' "$scratch/ldap-lifecycle-body")
    query --set=enabled="$enabled_id" --set=disabled="$disabled_id" <<'SQL'
UPDATE zulip.zerver_userprofile SET is_active=false WHERE id=:enabled;
UPDATE zulip.zerver_userprofile
SET delivery_email='previous-status-disabled@example.test', email='previous-status-disabled@example.test'
WHERE id=:disabled;
SQL
    native sync-ldap-account-status | grep -Fxq 'LDAP account status updates: 2'
    test "$(query --set=enabled="$enabled_id" --set=disabled="$disabled_id" --set=session_key="$session_key" <<'SQL'
SELECT enabled.is_active AND NOT disabled.is_active
   AND NOT EXISTS(SELECT 1 FROM zulip.django_session WHERE session_key=:'session_key')
FROM zulip.zerver_userprofile enabled CROSS JOIN zulip.zerver_userprofile disabled
WHERE enabled.id=:enabled AND disabled.id=:disabled;
SQL
)" = t
    test "$(query --set=enabled="$enabled_id" --set=disabled="$disabled_id" <<'SQL'
SELECT count(*) FROM zulip.zerver_realmauditlog WHERE acting_user_id IS NULL
  AND ((modified_user_id=:enabled AND event_type=104) OR (modified_user_id=:disabled AND event_type=103));
SQL
)" = 2
    request 200 /accounts/login/ "${cookies[@]}"
    : >"$scratch/ldap-lifecycle-events"
    for attempt in {1..15}; do
        request 200 /api/v1/events --config "$scratch/ldap-lifecycle-auth" --get \
            --data-urlencode "queue_id=$queue" --data-urlencode "last_event_id=$cursor" \
            --data-urlencode dont_block=true
        jq -c '.events[]' "$scratch/ldap-lifecycle-body" >>"$scratch/ldap-lifecycle-events"
        cursor=$(jq -er --argjson previous "$cursor" '[.events[].id, $previous] | max' \
            "$scratch/ldap-lifecycle-body")
        if jq -es --argjson enabled "$enabled_id" --argjson disabled "$disabled_id" '
            map(select(.type == "realm_user" and .op == "update") | .person)
            | any(.[]; .user_id == $enabled and .is_active == true)
                and any(.[]; .user_id == $disabled and .is_active == false)
        ' "$scratch/ldap-lifecycle-events" >/dev/null; then
            break
        fi
        test "$attempt" -lt 15
        sleep 1
    done
    request 200 /api/v1/events --config "$scratch/ldap-lifecycle-auth" --request DELETE \
        --data-urlencode "queue_id=$queue"
    native sync-ldap-account-status | grep -Fxq 'LDAP account status updates: 0'
    query --set=disabled="$disabled_id" --set=email="$disabled_email" <<'SQL'
UPDATE zulip.zerver_userprofile SET delivery_email=:'email', email=:'email' WHERE id=:disabled;
SQL
    printf 'Native LDAP synchronized linked account status across an address mismatch and revoked the old session.\n'

    previous_email=LDAP-Fixture@example.test
    query --set=profile="$enabled_id" --set=email="$previous_email" <<'SQL'
UPDATE zulip.zerver_userprofile
SET delivery_email=:'email', email=:'email', email_address_visibility=1 WHERE id=:profile;
SQL
    request 200 /api/v1/register --config "$scratch/ldap-lifecycle-auth" \
        --data-urlencode 'event_types=["realm_user"]' --data-urlencode 'fetch_event_types=[]'
    queue=$(jq -er '.queue_id | strings' "$scratch/ldap-lifecycle-body")
    native sync-ldap-emails | grep -Fxq 'LDAP delivery email updates: 1'
    test "$(query --set=profile="$enabled_id" --set=previous="$previous_email" --set=email="$enabled_email" <<'SQL'
SELECT EXISTS (
    SELECT FROM zulip.zerver_userprofile
    WHERE id=:profile AND delivery_email=:'email' AND email=:'email' AND is_active
) AND EXISTS (
    SELECT FROM zulip.zerver_realmauditlog WHERE modified_user_id=:profile AND event_type=125
      AND acting_user_id IS NULL AND extra_data->>'1'=:'previous' AND extra_data->>'2'=:'email'
);
SQL
)" = t
    request 200 /api/v1/events --config "$scratch/ldap-lifecycle-auth" --get \
        --data-urlencode "queue_id=$queue" --data-urlencode last_event_id=-1
    jq -e --argjson linked "$enabled_id" --arg email "$enabled_email" '
        any(.events[]; .type == "realm_user" and .op == "update"
            and .person.user_id == $linked and .person.delivery_email == $email)
    ' "$scratch/ldap-lifecycle-body" >/dev/null
    request 200 /api/v1/events --config "$scratch/ldap-lifecycle-auth" --request DELETE \
        --data-urlencode "queue_id=$queue"
    native sync-ldap-emails | grep -Fxq 'LDAP delivery email updates: 0'

    private_email=new-ldap-fixture@example.test
    private_id=$(query --set=email="$private_email" <<'SQL'
SELECT id FROM zulip.zerver_userprofile WHERE delivery_email=:'email';
SQL
)
    private_alias="user${private_id}@example.test"
    query --set=profile="$private_id" --set=alias="$private_alias" <<'SQL'
UPDATE zulip.zerver_userprofile SET delivery_email='previous-new-ldap-fixture@example.test',
    email=:'alias', email_address_visibility=3 WHERE id=:profile;
SQL
    native sync-ldap-emails | grep -Fxq 'LDAP delivery email updates: 1'
    test "$(query --set=profile="$private_id" --set=alias="$private_alias" --set=email="$private_email" <<'SQL'
SELECT delivery_email=:'email' AND email=:'alias' AND email_address_visibility=3
FROM zulip.zerver_userprofile WHERE id=:profile;
SQL
)" = t
    native sync-ldap-emails | grep -Fxq 'LDAP delivery email updates: 0'
    printf 'Native LDAP synchronized public and private delivery addresses and preserved the private alias.\n'

)
