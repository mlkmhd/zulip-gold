#!/bin/sh
set -eu

. /opt/zulip/runtime-connections.sh
configure_database_url zulip_search /run/secrets/search_database_password
exec gosu postgres /opt/zulip/zulip-search-worker
