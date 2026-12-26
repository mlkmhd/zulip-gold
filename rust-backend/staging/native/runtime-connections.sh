#!/bin/sh

configure_database_url() {
    role=$1
    password=$(cat "$2")
    if [ -z "$password" ]; then
        echo "The database password for $role is empty" >&2
        exit 1
    fi
    # tokio-postgres accepts backslash-escaped quotes and backslashes here.
    password=$(printf '%s' "$password" | sed "s/[\\\\']/\\\\&/g")
    export ZULIP_RUST_DATABASE_URL="host=/var/run/postgresql dbname=zulip user=$role password='$password'"
    unset password
}

read_access_token() {
    token=$(cat "$1")
    case "$token" in
        '' | *[!0-9a-f]*)
            echo "Expected a hexadecimal password in $1" >&2
            return 1
            ;;
    esac
    if [ "${#token}" -ne 64 ]; then
        echo "Expected 64 hexadecimal characters in $1" >&2
        return 1
    fi
    printf '%s' "$token"
}

configure_activity_broker() {
    broker_token=$(read_access_token /run/secrets/activity_broker_password)
    export ZULIP_RUST_AMQP_URL="amqp://zulip_activity:$broker_token@auth-broker:5672/%2f"
    unset broker_token
}
