# Source after the LDAP fixture account exists and with the configured avatar policy.
(
    set -Eeuo pipefail
    trap 'printf "LDAP avatar fixture failed at line %s\n" "$LINENO" >&2' ERR
    fixture="$scratch/ldap-avatar-check"
    mkdir "$fixture"
    base64 -d rust-backend/tests/fixtures/ldap_avatar.jpeg.base64 >"$fixture/original"
    hash=$(sha256sum "$fixture/original" | cut -d' ' -f1)
    previous=$(query -c "SELECT avatar_version FROM zulip.zerver_userprofile
        WHERE delivery_email='ldap-fixture@example.test' AND is_active")
    ldap_avatar_sync | grep -Fxq 'Synchronized 1 directory avatars.'
    change=$(query --set=hash="$hash" --set=version="$((previous + 1))" <<'SQL'
SELECT account.id,account.realm_id,account.avatar_version FROM zulip.zerver_userprofile account
WHERE account.delivery_email='ldap-fixture@example.test'
    AND account.avatar_source='U' AND account.avatar_hash=:'hash' AND account.avatar_version=:version
    AND 1=(SELECT count(*) FROM zulip.zerver_realmauditlog audit WHERE audit.modified_user_id=account.id
        AND audit.event_type=123 AND audit.acting_user_id IS NULL AND audit.extra_data->>'avatar_source'='U');
SQL
    )
    IFS='|' read -r user realm version <<<"$change"
    test -n "$version"
    avatar_salt=$(cat "$ldap_avatar_salt_path")
    name_hash=$(printf '%s:%s:%s' "$user" "$version" "$avatar_salt" | sha256sum | cut -c1-40)
    ldap_avatar_file "$realm/$name_hash.original" | cmp - "$fixture/original"
    ldap_avatar_file "$realm/$name_hash.png" >"$fixture/small.png"
    ldap_avatar_file "$realm/$name_hash-medium.png" >"$fixture/medium.png"
    file -b "$fixture/small.png" | grep -q '100 x 100'
    file -b "$fixture/medium.png" | grep -q '500 x 500'
    ldap_avatar_sync | grep -Fxq 'Synchronized 0 directory avatars.'
    test "$(query --set=user="$user" <<'SQL'
SELECT avatar_version FROM zulip.zerver_userprofile WHERE id=:user;
SQL
)" = "$version"
    printf 'Native LDAP avatar synchronization preserved the original and rendered both avatar sizes once.\n'
)
