#!/bin/sh
# Run against a dedicated release database with only create_internal_realm applied,
# using the default self-hosted production settings and a separate cache namespace.
set -eu
: "${PGDATABASE:?Set PGDATABASE to the dedicated system realm reference database}"

psql -X --no-password --quiet --tuples-only --no-align --set=ON_ERROR_STOP=1 <<'SQL'
BEGIN;

DO $check$
BEGIN
    IF (SELECT array_agg(string_id ORDER BY string_id) FROM zulip.zerver_realm)
       IS DISTINCT FROM ARRAY['zulipinternal']::varchar[]
       OR (SELECT array_agg(email ORDER BY email) FROM zulip.zerver_userprofile)
       IS DISTINCT FROM ARRAY[
           'emailgateway@zulip.com', 'nagios-receive-bot@zulip.com',
           'nagios-send-bot@zulip.com', 'nagios-staging-receive-bot@zulip.com',
           'nagios-staging-send-bot@zulip.com', 'notification-bot@zulip.com',
           'welcome-bot@zulip.com'
       ]::varchar[]
       OR EXISTS (
           SELECT FROM zulip.zerver_userprofile WHERE NOT is_bot OR left(password, 1) <> '!'
       )
       OR (SELECT array_agg(name ORDER BY id) FROM zulip.zerver_client)
       IS DISTINCT FROM ARRAY['Internal', 'website', 'ZulipMobile', 'ZulipElectron']::varchar[]
    THEN
        RAISE EXCEPTION 'Expected only the default production system realm, bots and clients';
    END IF;
END
$check$;

CREATE TEMP TABLE system_realm_template (table_name text PRIMARY KEY, records jsonb NOT NULL);
SELECT format(
    'INSERT INTO system_realm_template
     SELECT %L, jsonb_agg(to_jsonb(row_data) - %L::text[] ORDER BY %I)
     FROM zulip.%I AS row_data;',
    table_name, generated, id_column, table_name
)
FROM (VALUES
    ('zerver_realm', 'id', '{uuid,uuid_owner_secret,date_created}'),
    ('zerver_realmuserdefault', 'id', '{}'),
    ('zerver_usergroup', 'id', '{}'),
    ('zerver_namedusergroup', 'usergroup_ptr_id', '{}'),
    ('zerver_groupgroupmembership', 'id', '{}'),
    ('zerver_realmauthenticationmethod', 'id', '{}'),
    ('zerver_presencesequence', 'id', '{}'),
    ('zerver_client', 'id', '{}'),
    ('zerver_userprofile', 'id', '{api_key,password,uuid,date_joined,last_login}'),
    ('zerver_usergroupmembership', 'id', '{}'),
    ('zerver_realmauditlog', 'id', '{event_time}')
) AS tables(table_name, id_column, generated)
\gexec

SELECT jsonb_pretty(jsonb_object_agg(table_name, records)) FROM system_realm_template;
ROLLBACK;
SQL
