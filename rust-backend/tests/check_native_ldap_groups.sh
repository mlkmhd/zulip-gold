# Source after the fixture account has linked its LDAP identity.
(
    set -Eeuo pipefail
    trap 'printf "Native LDAP group fixture failed at line %s\n" "$LINENO" >&2' ERR
    account=$(query <<'SQL'
SELECT id FROM zulip.zerver_userprofile
WHERE delivery_email='ldap-fixture@example.test' AND is_active;
SQL
)
    test -n "$account"
    query --set=owner="$owner" <<'SQL' | jq -er '"user = " + ((.email + ":" + .key) | @json)' >"$scratch/ldap-groups-auth"
SELECT json_build_object('email', u.delivery_email, 'key', u.api_key)
FROM zulip.zerver_userprofile u JOIN zulip.zerver_realm r ON u.realm_id=r.id
WHERE u.delivery_email=:'owner' AND r.string_id='';
SQL
    groups_request() {
        local path=$1 status
        shift
        status=$(native_test_request "$scratch/ldap-groups-headers" "$scratch/ldap-groups-body"             --silent --show-error --max-time 35 --noproxy '*' --cacert "$certificate"             --config "$scratch/ldap-groups-auth"             --resolve "$ZULIP_NATIVE_HOST:$ZULIP_NATIVE_HTTPS_PORT:127.0.0.1"             "$@" "$ZULIP_NATIVE_BROWSER_ORIGIN$path")
        test "$status" = 200
    }
    for name in 'Directory Rotations' 'Directory Ignored'; do
        groups_request /api/v1/user_groups/create --data-urlencode "name=$name"             --data-urlencode description= --data-urlencode "members=[$account]"
        jq -e '.result=="success"' "$scratch/ldap-groups-body" >/dev/null
    done
    groups_request /api/v1/register --data-urlencode 'event_types=["user_group"]'         --data-urlencode 'fetch_event_types=[]'
    queue=$(jq -er '.queue_id | strings' "$scratch/ldap-groups-body")
    query --set=profile="$account" <<'SQL'
UPDATE zulip.zerver_userprofile SET delivery_email='ldap-outdated@example.test'
WHERE id=:profile;
SQL
    native sync-ldap-groups | grep -Fxq 'LDAP group membership updates: 2'
    test "$(query --set=profile="$account" <<'SQL'
SELECT string_agg(g.name, ',' ORDER BY g.name)
FROM zulip.zerver_namedusergroup g JOIN zulip.zerver_usergroupmembership m
  ON g.usergroup_ptr_id=m.user_group_id
WHERE m.user_profile_id=:profile AND g.name LIKE 'Directory %';
SQL
)" = 'Directory Ignored,Directory Operations'
    test "$(query --set=profile="$account" <<'SQL'
SELECT count(*) FROM zulip.zerver_realmauditlog audit
JOIN zulip.zerver_namedusergroup g ON g.usergroup_ptr_id=audit.modified_user_group_id
JOIN zulip.zerver_namedusergroup owners ON owners.realm_id=g.realm_id
 AND owners.name='role:owners' AND owners.is_system_group
WHERE audit.acting_user_id IS NULL AND (
  (g.name='Directory Operations' AND g.can_manage_group_id=owners.usergroup_ptr_id
   AND g.can_add_members_group_id=owners.usergroup_ptr_id
   AND (audit.event_type=701 OR (audit.event_type=703 AND audit.modified_user_id=:profile)))
  OR (g.name='Directory Rotations' AND audit.event_type=704 AND audit.modified_user_id=:profile));
SQL
)" = 3
    test "$(query <<'SQL'
SELECT count(*) FROM zulip.zerver_namedusergroup WHERE name='Directory Missing';
SQL
)" = 0
    groups_request /api/v1/events --get --data-urlencode "queue_id=$queue"         --data-urlencode last_event_id=-1
    jq -e --argjson account "$account" '
        any(.events[]; .type=="user_group" and .op=="add" and .group.name=="Directory Operations")
        and any(.events[]; .type=="user_group" and .op=="add_members" and .user_ids==[$account])
        and any(.events[]; .type=="user_group" and .op=="remove_members" and .user_ids==[$account])
    ' "$scratch/ldap-groups-body" >/dev/null
    groups_request /api/v1/events --request DELETE --data-urlencode "queue_id=$queue"
    native sync-ldap-groups | grep -Fxq 'LDAP group membership updates: 0'
    query --set=profile="$account" <<'SQL'
UPDATE zulip.zerver_userprofile SET delivery_email='ldap-fixture@example.test' WHERE id=:profile;
SQL
    printf 'Native LDAP synchronized selected memberships, preserved unmanaged groups, and emitted group events.\n'
)

(
    set -Eeuo pipefail
    trap 'printf "Native nested LDAP group fixture failed at line %s\n" "$LINENO" >&2' ERR
    directory_policy=${ZULIP_NATIVE_BROWSER_LDAP_POLICY:-${ZULIP_RUST_NATIVE_LDAP_POLICY:?Set the fixture directory policy}}
    nested_policy="$scratch/ldap-nested-groups.json"
    direct_policy="$scratch/ldap-direct-groups.json"
    jq '.groups.names += ["Directory Nested Test"] | .groups.nested=false' "$directory_policy" >"$direct_policy"
    jq '.groups.nested=true' "$direct_policy" >"$nested_policy"
    sync_groups() {
        ZULIP_NATIVE_BROWSER_LDAP_POLICY="$1" ZULIP_RUST_NATIVE_LDAP_POLICY="$1" \
            native sync-ldap-groups
    }

    sync_groups "$direct_policy" | grep -Fxq 'LDAP group membership updates: 0'
    sync_groups "$nested_policy" | grep -Fxq 'LDAP group membership updates: 1'
    test "$(query <<'SQL'
SELECT string_agg(g.name, ',' ORDER BY g.name)
FROM zulip.zerver_namedusergroup g JOIN zulip.zerver_usergroupmembership m
    ON m.user_group_id=g.usergroup_ptr_id
JOIN zulip.zerver_userprofile account ON account.id=m.user_profile_id
WHERE account.delivery_email='ldap-fixture@example.test' AND g.name LIKE 'Directory %';
SQL
)" = 'Directory Ignored,Directory Nested Test,Directory Operations'
    sync_groups "$nested_policy" | grep -Fxq 'LDAP group membership updates: 0'
    sync_groups "$direct_policy" | grep -Fxq 'LDAP group membership updates: 1'
    printf 'Native LDAP followed a cyclic directory group hierarchy and preserved unmanaged membership.\n'
)
