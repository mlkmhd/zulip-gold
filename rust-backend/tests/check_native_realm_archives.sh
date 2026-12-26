#!/usr/bin/env bash
# Exercise the organization archive commands with a fixture shaped like a Zulip export.
set -euo pipefail

zulip_db=$(realpath "${1:?Pass the path to the zulip-db executable}")
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT

source=$scratch/realm-export
mkdir -p "$source"/{avatars,uploads,emoji,realm_icons}
cat >"$source/realm.json" <<'JSON'
{"import_source":"zulip","zerver_realm":[{"id":42}],"zerver_userprofile":[{"id":8}],"zerver_userprofile_mirrordummy":[]}
JSON
cat >"$source/migration_status.json" <<'JSON'
{"zulip_version":"12.0-dev","migrations_by_app":{"zerver":["[X] first","[X] last"],"corporate":["[X] cloud-only"]}}
JSON
cat >"$scratch/server.json" <<'JSON'
{"zulip_version":"12.1","migrations_by_app":{"zerver":["[X] last","[X] first"]}}
JSON
printf '{"zerver_attachment":[{"path_id":"42/local-file"}]}\n' >"$source/attachment.json"
printf '{"zerver_message":[{"id":1}],"zerver_usermessage":[{"message":1,"user_profile":8}]}\n' \
    >"$source/messages-000001.json"
mkdir "$source/uploads/42"
printf 'fixture upload\000\377' >"$source/uploads/42/local-file"
printf '[{"path":"42/local-file","file_name":"nested upload"}]\n' >"$source/uploads/records.json"
for category in avatars emoji realm_icons; do
    printf '[]\n' >"$source/$category/records.json"
done

archive="$scratch/realm.tar.gz"
"$zulip_db" pack-realm "$source" "$archive"
test "$(stat -c %a "$archive")" = 600
"$zulip_db" unpack-realm "$archive" "$scratch/native"
test "$(stat -c %a "$scratch/native")" = 700
diff -r "$source" "$scratch/native"

tar -czf "$scratch/legacy.tar.gz" -C "$scratch" realm-export
"$zulip_db" unpack-realm "$scratch/legacy.tar.gz" "$scratch/legacy"
diff -r "$source" "$scratch/legacy"
report=$("$zulip_db" check-realm-import "$scratch/legacy" "$scratch/server.json")
[[ $report == *'"realm_id":42'* && $report == *'"messages":1'* && $report == *'"attachments":1'* ]]

printf '{"zulip_version":"12.1","migrations_by_app":{"zerver":["[X] first","[ ] last"]}}\n' >"$scratch/server.json"
if "$zulip_db" check-realm-import "$scratch/legacy" "$scratch/server.json"; then
    echo "Expected a migration mismatch" >&2
    exit 1
fi

mv "$source/messages-000001.json" "$source/messages-000002.json"
if "$zulip_db" pack-realm "$source" "$scratch/gap.tar.gz"; then
    echo "Expected a message batch gap to be rejected" >&2
    exit 1
fi
test ! -e "$scratch/gap.tar.gz"
mv "$source/messages-000002.json" "$source/messages-000001.json"

printf '[{"path":"../realm.json"}]\n' >"$source/uploads/records.json"
tar -czf "$scratch/bad-records.tar.gz" -C "$scratch" realm-export
if "$zulip_db" unpack-realm "$scratch/bad-records.tar.gz" "$scratch/bad-records"; then
    echo "Expected an invalid file reference to be rejected" >&2
    exit 1
fi
test ! -e "$scratch/bad-records"

head -c -8 "$archive" >"$scratch/truncated.tar.gz"
if "$zulip_db" unpack-realm "$scratch/truncated.tar.gz" "$scratch/truncated"; then
    echo "Expected a truncated archive to be rejected" >&2
    exit 1
fi
test ! -e "$scratch/truncated"
