#!/usr/bin/env bash
# Verify that preflight Compose commands cannot consume an owner's password.
set -euo pipefail

repository=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)
installer="$repository/scripts/setup/install"
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
mkdir -p "$scratch/message-profile/static/images"
cat >"$scratch/docker" <<'STUB'
#!/usr/bin/env bash
set -euo pipefail
case " $* " in
    *" database-admin create-first-realm "*)
        cat >"$ZULIP_NATIVE_FILES/received-password"
        ;;
    *)
        cat >/dev/null
        case " $* " in
            *" database-admin installation-state "*) printf 'empty\n' ;;
            *" database-admin first-realm-state "*) printf 'missing\n' ;;
            *" database-admin root-browser-enabled "*) printf '1\n' ;;
            *" database-admin messaging-realm-urls "*) printf '{"2":"https://example.test"}\n' ;;
        esac
        ;;
esac
STUB
chmod 700 "$scratch/docker"
export PATH="$scratch:$PATH"
export ZULIP_NATIVE_FILES=$scratch ZULIP_NATIVE_HOST=example.test
export ZULIP_NATIVE_BROWSER_ORIGIN=https://example.test
unset ZULIP_NATIVE_MESSAGE_REALM_URLS
printf 'disposable installer password\n' >"$scratch/expected"
"$installer" --native install 'Example organization' owner@example.test 'Test Owner' - <"$scratch/expected"
cmp "$scratch/expected" "$scratch/received-password"
"$installer" --native install 'Example organization' owner@example.test 'Test Owner' "$scratch/expected" </dev/null
cmp "$scratch/expected" "$scratch/received-password"
attribution=interactive-bot/giphy/powered-by-giphy.png
cmp "$repository/static/images/$attribution" "$scratch/message-profile/static/images/$attribution"
