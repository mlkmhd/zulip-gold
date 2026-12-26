#!/bin/sh
# Run against a dedicated self-hosted release database with the system realm
# and one root organization with its first owner and default channels.
set -eu
: "${PGDATABASE:?Set PGDATABASE to the dedicated first realm reference database}"

psql -X --no-password --quiet --tuples-only --no-align --set=ON_ERROR_STOP=1 <<'SQL'
BEGIN;

CREATE TEMP TABLE root_realm AS SELECT id FROM zulip.zerver_realm WHERE string_id = '';
CREATE TEMP TABLE root_owner AS
SELECT id FROM zulip.zerver_userprofile WHERE realm_id = (SELECT id FROM root_realm);
DO $check$
BEGIN
    IF (SELECT count(*) FROM zulip.zerver_realm) <> 2
       OR (SELECT count(*) FROM root_owner) <> 1
       OR NOT EXISTS (
           SELECT FROM zulip.zerver_userprofile WHERE id = (SELECT id FROM root_owner)
           AND role = 100 AND is_active AND NOT is_bot
       )
       OR (SELECT count(*) FROM zulip.zerver_stream WHERE realm_id = (SELECT id FROM root_realm)) <> 3
    THEN
        RAISE EXCEPTION 'Expected the system realm and one root realm with only its first owner and three channels';
    END IF;
END
$check$;

CREATE TEMP TABLE root_template (table_name text PRIMARY KEY, records jsonb NOT NULL);
SELECT format(
    'INSERT INTO root_template
     SELECT %L, jsonb_agg(to_jsonb(row_data) - %L::text[] ORDER BY %I)
     FROM zulip.%I AS row_data WHERE %s;',
    table_name, generated, id_column, table_name,
    coalesce(filter, 'realm_id = (SELECT id FROM root_realm)')
)
FROM (VALUES
    ('zerver_realm', 'id', '{name,uuid,uuid_owner_secret,date_created}',
        'id = (SELECT id FROM root_realm)'),
    ('zerver_realmuserdefault', 'id', '{}', NULL),
    ('zerver_usergroup', 'id', '{}', NULL),
    ('zerver_namedusergroup', 'usergroup_ptr_id', '{}', NULL),
    ('zerver_groupgroupmembership', 'id', '{}',
        'supergroup_id IN (SELECT id FROM zulip.zerver_usergroup WHERE realm_id = (SELECT id FROM root_realm))'),
    ('zerver_realmauthenticationmethod', 'id', '{}', NULL),
    ('zerver_presencesequence', 'id', '{}', NULL),
    ('zerver_stream', 'id', '{date_created}', NULL),
    ('zerver_recipient', 'id', '{}',
        'id IN (SELECT recipient_id FROM zulip.zerver_stream WHERE realm_id = (SELECT id FROM root_realm))'),
    ('zerver_defaultstream', 'id', '{}', NULL),
    ('zerver_userprofile', 'id', '{email,delivery_email,full_name,api_key,password,uuid,date_joined,last_login}', NULL),
    ('zerver_usergroupmembership', 'id', '{}', 'user_profile_id = (SELECT id FROM root_owner)'),
    ('zerver_subscription', 'id', '{}', 'user_profile_id = (SELECT id FROM root_owner)'),
    ('zerver_onboardingstep', 'id', '{timestamp}', 'user_id = (SELECT id FROM root_owner)'),
    ('zerver_realmauditlog', 'id', '{event_time}', NULL)
) AS tables(table_name, id_column, generated, filter)
\gexec

SELECT jsonb_pretty(jsonb_object_agg(table_name, records)) FROM root_template;
ROLLBACK;
SQL
