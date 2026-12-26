LOCK TABLE zulip.zerver_realm IN SHARE ROW EXCLUSIVE MODE;
SET LOCAL search_path = pg_catalog, zulip, pg_temp;
SET CONSTRAINTS ALL DEFERRED;

CREATE INDEX ON pg_temp.zulip_import_rows (name);
CREATE TEMP TABLE zulip_import_ids (
    name text NOT NULL,
    old_id bigint NOT NULL,
    new_id bigint NOT NULL,
    PRIMARY KEY (name, old_id)
) ON COMMIT DROP;

CREATE FUNCTION pg_temp.import_identifier(target text, original bigint)
RETURNS bigint LANGUAGE plpgsql STABLE STRICT AS $lookup$
DECLARE
    mapped bigint;
BEGIN
    SELECT new_id INTO mapped FROM pg_temp.zulip_import_ids
    WHERE name = target AND old_id = original;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'Missing import reference to % with ID %', target, original;
    END IF;
    RETURN mapped;
END
$lookup$;

DO $import$
DECLARE
    tables constant text[] := ARRAY[
        'zerver_realm', 'zerver_realmuserdefault', 'zerver_usergroup',
        'zerver_namedusergroup', 'zerver_groupgroupmembership', 'zerver_channelfolder',
        'zerver_stream', 'zerver_recipient', 'zerver_userprofile',
        'zerver_defaultstream', 'zerver_realmauthenticationmethod', 'zerver_presencesequence',
        'zerver_realmdomain', 'zerver_realmemoji', 'zerver_realmfilter', 'zerver_realmplayground',
        'zerver_customprofilefield', 'zerver_customprofilefieldvalue', 'zerver_usergroupmembership',
        'zerver_subscription', 'zerver_client', 'zerver_message', 'zerver_usermessage',
        'zerver_reaction', 'zerver_submessage', 'zerver_onboardingusermessage',
        'zerver_realmauditlog', 'zerver_realmexport', 'zerver_userpresence',
        'analytics_realmcount', 'analytics_streamcount', 'analytics_usercount'
    ];
    table_name text;
    target_table regclass;
    source jsonb;
    record_data jsonb;
    field record;
    column_plan jsonb;
    value jsonb;
    key_name text;
    keys text[];
    column_names text;
    row_id bigint;
    realm_id_new integer;
    subdomain text;
    system_realm text;
    group_ids jsonb;
    shared_client_id bigint;
BEGIN
    SELECT setting.value INTO STRICT subdomain
    FROM pg_temp.zulip_import_settings AS setting WHERE setting.name = 'subdomain';
    SELECT setting.value INTO STRICT system_realm
    FROM pg_temp.zulip_import_settings AS setting WHERE setting.name = 'system_realm';
    IF EXISTS (SELECT FROM zulip.zerver_realm WHERE string_id = subdomain) THEN
        RAISE EXCEPTION 'Destination organization already exists';
    END IF;
    IF NOT EXISTS (SELECT FROM zulip.zerver_realm WHERE string_id = system_realm) THEN
        RAISE EXCEPTION 'Initialize the destination server and system organization before import';
    END IF;
    IF EXISTS (
        SELECT FROM pg_temp.zulip_import_rows
        WHERE NOT (name = ANY(tables)) AND name <> 'zerver_userprofile_crossrealm'
    ) THEN
        RAISE EXCEPTION 'Archive contains an unsupported import table';
    END IF;

    FOREACH table_name IN ARRAY tables LOOP
        IF table_name = 'zerver_namedusergroup' THEN
            INSERT INTO pg_temp.zulip_import_ids
            SELECT table_name, (data->>'id')::bigint,
                pg_temp.import_identifier('zerver_usergroup', (data->>'id')::bigint)
            FROM pg_temp.zulip_import_rows WHERE name = table_name;
        ELSIF table_name = 'zerver_client' THEN
            -- Client names are shared across organizations.
            FOR source IN SELECT data FROM pg_temp.zulip_import_rows WHERE name = table_name LOOP
                INSERT INTO zulip.zerver_client (name) VALUES (source->>'name')
                ON CONFLICT (name) DO UPDATE SET name = EXCLUDED.name RETURNING id INTO shared_client_id;
                INSERT INTO pg_temp.zulip_import_ids
                VALUES (table_name, (source->>'id')::bigint, shared_client_id);
            END LOOP;
        ELSE
            INSERT INTO pg_temp.zulip_import_ids
            SELECT table_name, (data->>'id')::bigint,
                nextval(pg_get_serial_sequence(format('zulip.%I', table_name), 'id'))
            FROM pg_temp.zulip_import_rows WHERE name = table_name
            ORDER BY (data->>'id')::bigint;
        END IF;
    END LOOP;

    -- The archive may refer to a cross-realm bot by its source ID. Only
    -- use the destination bot with that email in the system organization.
    INSERT INTO pg_temp.zulip_import_ids
    SELECT 'zerver_userprofile', (source_bot.data->>'id')::bigint, bot.id
    FROM pg_temp.zulip_import_rows AS source_bot
    LEFT JOIN zulip.zerver_realm AS internal_realm ON internal_realm.string_id = system_realm
    LEFT JOIN zulip.zerver_userprofile AS bot
        ON bot.realm_id = internal_realm.id AND bot.is_bot AND lower(bot.email) = lower(source_bot.data->>'email')
        AND lower(bot.email) IN ('notification-bot@zulip.com', 'emailgateway@zulip.com', 'welcome-bot@zulip.com')
    WHERE source_bot.name = 'zerver_userprofile_crossrealm';

    SELECT new_id INTO STRICT realm_id_new FROM pg_temp.zulip_import_ids WHERE name = 'zerver_realm';

    FOREACH table_name IN ARRAY tables LOOP
        IF table_name = 'zerver_client' THEN
            CONTINUE;
        END IF;
        target_table := format('zulip.%I', table_name)::regclass;
        SELECT jsonb_agg(jsonb_build_object(
            'name', a.attname, 'type', a.atttypid::regtype::text,
            'reference', target.relname
        ) ORDER BY a.attnum) INTO column_plan
        FROM pg_catalog.pg_attribute AS a
        LEFT JOIN pg_catalog.pg_constraint AS fk
            ON fk.conrelid = target_table AND fk.contype = 'f' AND fk.conkey = ARRAY[a.attnum]
        LEFT JOIN pg_catalog.pg_class AS target ON target.oid = fk.confrelid
        WHERE a.attrelid = target_table AND a.attnum > 0 AND NOT a.attisdropped AND a.attgenerated = '';

        FOR source IN SELECT data FROM pg_temp.zulip_import_rows WHERE name = table_name LOOP
            row_id := pg_temp.import_identifier(table_name, (source->>'id')::bigint);
            CASE table_name
                WHEN 'zerver_realm' THEN
                    IF 'U' IN (source->>'icon_source', source->>'logo_source', source->>'night_logo_source') THEN
                        RAISE EXCEPTION 'Import of uploaded organization icons or logos is unavailable';
                    END IF;
                    source := source || jsonb_build_object(
                        'string_id', subdomain, 'uuid', gen_random_uuid(),
                        'uuid_owner_secret', 'zuliprealm_' || replace(gen_random_uuid()::text, '-', ''),
                        'plan_type', 1, 'push_notifications_enabled', false,
                        'push_notifications_enabled_end_timestamp', NULL,
                        'scheduled_deletion_date', NULL, 'demo_organization_scheduled_deletion_date', NULL
                    );
                WHEN 'zerver_namedusergroup' THEN
                    source := source || jsonb_build_object(
                        'usergroup_ptr', source->'id', 'realm', source->'realm_for_sharding'
                    );
                WHEN 'zerver_stream' THEN
                    source := source || jsonb_build_object('first_message_id', NULL, 'subscriber_count', 0);
                WHEN 'zerver_userprofile' THEN
                    IF source->>'avatar_source' = 'U' THEN
                        RAISE EXCEPTION 'Import of uploaded avatars is unavailable';
                    END IF;
                    source := source || jsonb_build_object(
                        'uuid', gen_random_uuid(), 'api_key', replace(gen_random_uuid()::text, '-', ''),
                        'password', '!' || gen_random_uuid()::text, 'last_login', NULL,
                        'is_staff', false, 'is_superuser', false, 'can_forge_sender', false,
                        'can_create_users', false, 'last_active_message_id', (
                            SELECT new_id FROM pg_temp.zulip_import_ids
                            WHERE name = 'zerver_message' AND old_id = (source->>'last_active_message_id')::bigint
                        ),
                        'third_party_api_state', '{}'::jsonb,
                        'email', CASE WHEN (source->>'email_address_visibility')::integer = 1
                            THEN source->>'delivery_email'
                            ELSE 'user' || row_id || '@' || subdomain || '.example.invalid' END
                    );
                WHEN 'zerver_recipient' THEN
                    IF (source->>'type')::integer IS DISTINCT FROM 2 THEN
                        RAISE EXCEPTION 'Public imports support channel recipients';
                    END IF;
                    source := jsonb_set(source, '{type_id}', to_jsonb(
                        pg_temp.import_identifier('zerver_stream', (source->>'type_id')::bigint)
                    ));
                WHEN 'zerver_message' THEN
                    IF (source->>'has_attachment')::boolean OR (source->>'is_channel_message')::boolean IS DISTINCT FROM true THEN
                        RAISE EXCEPTION 'Public imports support channel messages without attachments';
                    END IF;
                    source := source || jsonb_build_object('search_tsvector', NULL);
                WHEN 'zerver_realmemoji' THEN
                    IF source->>'file_name' IS NOT NULL OR (source->>'deactivated')::boolean IS DISTINCT FROM true THEN
                        RAISE EXCEPTION 'Import of uploaded emoji is unavailable';
                    END IF;
                WHEN 'zerver_realmexport' THEN
                    source := source || jsonb_build_object('status', 6, 'export_path', NULL, 'acting_user', NULL);
                WHEN 'zerver_realmauditlog' THEN
                    source := source || jsonb_build_object('event_last_message_id', (
                        SELECT new_id FROM pg_temp.zulip_import_ids
                        WHERE name = 'zerver_message' AND old_id = (source->>'event_last_message_id')::bigint
                    ));
                    FOREACH key_name IN ARRAY ARRAY['subgroup_ids', 'supergroup_ids'] LOOP
                        IF source->'extra_data' ? key_name THEN
                            SELECT coalesce(jsonb_agg(pg_temp.import_identifier('zerver_usergroup', link.id::bigint)
                                ORDER BY link.position), '[]'::jsonb) INTO group_ids
                            FROM jsonb_array_elements_text(source->'extra_data'->key_name)
                                WITH ORDINALITY AS link(id, position);
                            source := jsonb_set(source, ARRAY['extra_data', key_name], group_ids);
                        END IF;
                    END LOOP;
                ELSE
                    NULL;
            END CASE;

            record_data := '{}'::jsonb;
            keys := ARRAY[]::text[];
            FOR field IN SELECT * FROM jsonb_to_recordset(column_plan) AS p(name text, type text, reference text) LOOP
                key_name := field.name;
                IF field.name = 'id' THEN
                    value := to_jsonb(row_id);
                ELSIF source ? field.name THEN
                    value := source->field.name;
                ELSE
                    key_name := CASE WHEN field.name = 'flags' THEN 'flags_mask'
                        ELSE regexp_replace(field.name, '_id$', '') END;
                    IF NOT (source ? key_name) THEN
                        CONTINUE;
                    END IF;
                    value := source->key_name;
                END IF;
                IF value <> 'null'::jsonb THEN
                    IF field.reference IS NOT NULL THEN
                        value := to_jsonb(pg_temp.import_identifier(field.reference, (value #>> '{}')::bigint));
                    ELSIF field.type = 'timestamp with time zone' AND jsonb_typeof(value) = 'number' THEN
                        value := to_jsonb(to_timestamp((value #>> '{}')::double precision));
                    END IF;
                END IF;
                keys := array_append(keys, field.name);
                record_data := record_data || jsonb_build_object(field.name, value);
            END LOOP;

            SELECT string_agg(format('%I', key), ',') INTO column_names FROM unnest(keys) AS key;
            EXECUTE format(
                'INSERT INTO %1$s (%2$s) SELECT %2$s FROM jsonb_populate_record(NULL::%1$s, $1)',
                target_table, column_names
            ) USING record_data;
        END LOOP;
    END LOOP;

    IF EXISTS (
        SELECT FROM zulip.zerver_message AS m JOIN zulip.zerver_recipient AS r ON r.id = m.recipient_id
        JOIN zulip.zerver_stream AS s ON r.type = 2 AND s.id = r.type_id
        WHERE m.realm_id = realm_id_new AND s.invite_only
    ) THEN
        RAISE EXCEPTION 'Public archives cannot import messages in private channels';
    END IF;

    UPDATE zulip.zerver_stream AS s SET
        first_message_id = (SELECT min(m.id) FROM zulip.zerver_message AS m WHERE m.recipient_id = s.recipient_id),
        subscriber_count = (SELECT count(*) FROM zulip.zerver_subscription AS sub
            WHERE sub.recipient_id = s.recipient_id AND sub.active AND sub.is_user_active)
    WHERE s.realm_id = realm_id_new;
    RAISE NOTICE 'Imported organization % with ID %', subdomain, realm_id_new;
END
$import$;
