#!/bin/sh
set -eu

# shellcheck source=runtime-connections.sh
. /opt/zulip/runtime-connections.sh
configure_database_url zulip_search /run/secrets/search_database_password
exec gosu postgres /opt/zulip/zulip-search-worker
