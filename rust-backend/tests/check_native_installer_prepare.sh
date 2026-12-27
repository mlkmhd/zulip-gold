#!/usr/bin/env bash
# Verify the combined installer's runtime files before invoking Compose.
set -euo pipefail

installer=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)/scripts/setup/install
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
export ZULIP_NATIVE_FILES="$scratch/native site"
unset ZULIP_NATIVE_HOST ZULIP_NATIVE_BROWSER_ORIGIN
mkdir "$scratch/bin" "$scratch/hunspell"
for binary in zulip-http zulip-db zulip-activity-worker zulip-event-notice-worker zulip-search-worker; do
    printf '#!/bin/sh\nexit 0\n' >"$scratch/bin/$binary"
    chmod 755 "$scratch/bin/$binary"
done
printf '1\nexample\n' >"$scratch/hunspell/en_US.dic"
printf 'SET UTF-8\n' >"$scratch/hunspell/en_US.aff"
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -noenc \
    -days 1 -subj '/CN=example.test' -out "$scratch/cert" -keyout "$scratch/key" 2>/dev/null
openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:prime256v1 -out "$scratch/other-key"

prepare() {
    "$installer" --native prepare "$scratch/bin" "$scratch/hunspell" "$scratch/cert" "$1"
}

if prepare "$scratch/other-key" >"$scratch/output" 2>&1; then
    echo "Expected a mismatched TLS key to be rejected" >&2
    exit 1
fi
grep -Fxq 'The TLS certificate and private key do not match' "$scratch/output"
test ! -e "$ZULIP_NATIVE_FILES"

mv "$scratch/hunspell/en_US.aff" "$scratch/affix"
if prepare "$scratch/key" >"$scratch/output" 2>&1; then
    echo "Expected a missing dictionary file to be rejected" >&2
    exit 1
fi
test ! -e "$ZULIP_NATIVE_FILES"
test -z "$(find "$scratch" -maxdepth 1 -name '.zulip-native.*' -print -quit)"
mv "$scratch/affix" "$scratch/hunspell/en_US.aff"

prepare "$scratch/key"
test "$(stat -c '%a' "$ZULIP_NATIVE_FILES")" = 700
test "$(stat -c '%a' "$ZULIP_NATIVE_FILES/secrets")" = 700
test -x "$ZULIP_NATIVE_FILES/bin/zulip-search-worker"
test ! -e "$ZULIP_NATIVE_FILES/bin/zulip-scheduled-worker"
test -d "$ZULIP_NATIVE_FILES/locale"
test -d "$ZULIP_NATIVE_FILES/backups"
cmp "$scratch/hunspell/en_US.dic" "$ZULIP_NATIVE_FILES/tsearch_data/en_us.dict"
cmp "$scratch/hunspell/en_US.aff" "$ZULIP_NATIVE_FILES/tsearch_data/en_us.affix"
test -s "$ZULIP_NATIVE_FILES/tsearch_data/zulip_english.stop"
cmp "$scratch/cert" "$ZULIP_NATIVE_FILES/secrets/browser_tls_certificate"
cmp "$scratch/key" "$ZULIP_NATIVE_FILES/secrets/browser_tls_key"
for secret in "$ZULIP_NATIVE_FILES"/secrets/*; do
    test "$(stat -c '%a' "$secret")" = 600
done
test "$(find "$ZULIP_NATIVE_FILES/secrets" -type f | wc -l)" -eq 10
test "$(grep -hlEx '[0-9a-f]{64}' "$ZULIP_NATIVE_FILES"/secrets/* | wc -l)" -eq 8
cp "$ZULIP_NATIVE_FILES/secrets/session_key" "$scratch/expected"
if prepare "$scratch/key" >"$scratch/output" 2>&1; then
    echo "Expected an existing runtime directory to be rejected" >&2
    exit 1
fi
grep -Fxq 'The native runtime directory already exists' "$scratch/output"
cmp "$scratch/expected" "$ZULIP_NATIVE_FILES/secrets/session_key"

ZULIP_NATIVE_FILES="$scratch/concurrent"
install -m 755 "$scratch/bin/zulip-search-worker" "$scratch/bin/zulip-scheduled-worker"
prepare "$scratch/key" >"$scratch/first-output" 2>&1 &
first=$!
prepare "$scratch/key" >"$scratch/second-output" 2>&1 &
second=$!
successes=0
for job in "$first" "$second"; do
    if wait "$job"; then
        successes=$((successes + 1))
    fi
done
test "$successes" -eq 1
test -s "$ZULIP_NATIVE_FILES/secrets/session_key"
test -x "$ZULIP_NATIVE_FILES/bin/zulip-scheduled-worker"
test -z "$(find "$scratch" -maxdepth 1 -name '.zulip-native.*' -print -quit)"

export ZULIP_NATIVE_HOST=example.test ZULIP_NATIVE_BROWSER_ORIGIN=https://example.test
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -noenc \
    -days 1 -subj '/CN=example.test' -out "$scratch/renewed-cert" -keyout "$scratch/renewed-key" 2>/dev/null
"$installer" --native install-tls "$scratch/renewed-cert" "$scratch/renewed-key"
tls_current="$ZULIP_NATIVE_FILES/tls/current"
tls_release=$(readlink -- "$tls_current")
cmp "$scratch/renewed-cert" "$tls_current/browser_tls_certificate"
cmp "$scratch/renewed-key" "$tls_current/browser_tls_key"
test "$(stat -c '%a' "$tls_current/browser_tls_key")" = 600
if "$installer" --native install-tls "$scratch/renewed-cert" "$scratch/other-key" >"$scratch/output" 2>&1; then
    echo "Expected a mismatched TLS renewal to be rejected" >&2
    exit 1
fi
grep -Fxq 'The TLS certificate and private key do not match' "$scratch/output"
test "$(readlink -- "$tls_current")" = "$tls_release"
test "$(find "$ZULIP_NATIVE_FILES/tls" -mindepth 1 -maxdepth 1 -type d | wc -l)" -eq 1
cmp "$scratch/cert" "$ZULIP_NATIVE_FILES/secrets/browser_tls_certificate"

cp -r "$scratch/bin" "$scratch/replacement-bin"
rm "$scratch/replacement-bin/zulip-scheduled-worker"
if "$installer" --native install-binaries "$scratch/replacement-bin" >"$scratch/output" 2>&1; then
    echo "Expected a replacement without an installed worker to be rejected" >&2
    exit 1
fi
grep -Fxq 'Include the currently installed worker zulip-scheduled-worker in the replacement binaries' "$scratch/output"
test ! -e "$ZULIP_NATIVE_FILES/binaries/current"
cp -p "$scratch/bin/zulip-scheduled-worker" "$scratch/replacement-bin/zulip-scheduled-worker"
printf '#!/bin/sh\nprintf "replacement binary\\n"\n' > "$scratch/replacement-bin/zulip-db"
"$installer" --native install-binaries "$scratch/replacement-bin"
binary_release=$(readlink -- "$ZULIP_NATIVE_FILES/binaries/current")
test "$("$ZULIP_NATIVE_FILES/binaries/current/zulip-db")" = 'replacement binary'
test -x "$ZULIP_NATIVE_FILES/binaries/current/zulip-scheduled-worker"
rm "$scratch/replacement-bin/zulip-http"
if "$installer" --native install-binaries "$scratch/replacement-bin" >"$scratch/output" 2>&1; then
    echo "Expected a replacement without the HTTP executable to be rejected" >&2
    exit 1
fi
test "$(readlink -- "$ZULIP_NATIVE_FILES/binaries/current")" = "$binary_release"
test "$(find "$ZULIP_NATIVE_FILES/binaries" -mindepth 1 -maxdepth 1 -type d | wc -l)" -eq 1
