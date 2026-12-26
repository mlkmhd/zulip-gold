-- Serialize the first organization setup with other organization writers.
LOCK TABLE zulip.zerver_realm IN SHARE ROW EXCLUSIVE MODE;
SET CONSTRAINTS ALL DEFERRED;

CREATE TEMP TABLE zulip_first_realm_ids (
    table_name text NOT NULL,
    old_id bigint NOT NULL,
    new_id bigint NOT NULL,
    PRIMARY KEY (table_name, old_id)
) ON COMMIT DROP;

DO $create_realm$
DECLARE
    seed_table text;
    seed_rows jsonb;
    row_data jsonb;
    id_column text;
    identity_sequence regclass;
    new_id bigint;
    system_subdomain text;
    owner_email text;
    fk record;
    audit_key text;
    audit_groups jsonb;
    tables text[] := ARRAY[
        'zerver_realm', 'zerver_realmuserdefault', 'zerver_usergroup',
        'zerver_namedusergroup', 'zerver_groupgroupmembership',
        'zerver_realmauthenticationmethod', 'zerver_presencesequence', 'zerver_stream',
        'zerver_recipient', 'zerver_defaultstream', 'zerver_userprofile',
        'zerver_usergroupmembership', 'zerver_subscription', 'zerver_onboardingstep',
        'zerver_realmauditlog'
    ];
BEGIN
    SELECT records #>> '{0,system_subdomain}' INTO STRICT system_subdomain
    FROM pg_temp.zulip_realm_template WHERE name = 'zerver_realm';
    IF (SELECT array_agg(string_id::text) FROM zulip.zerver_realm)
       IS DISTINCT FROM ARRAY[system_subdomain]
    THEN
        RAISE EXCEPTION 'create-first-realm requires an installation with only the internal organization';
    END IF;

    SELECT records #>> '{0,delivery_email}' INTO STRICT owner_email
    FROM pg_temp.zulip_realm_template WHERE name = 'zerver_userprofile';
    IF EXISTS (
        SELECT FROM zulip.zerver_userprofile WHERE lower(email) = lower(owner_email)
    ) THEN
        RAISE EXCEPTION 'The owner email is already used by an internal account';
    END IF;

    -- Reserve identifiers before inserting records with cyclic foreign keys.
    FOREACH seed_table IN ARRAY tables LOOP
        IF seed_table = 'zerver_namedusergroup' THEN
            -- The named group extends the base group and shares its ID.
            INSERT INTO pg_temp.zulip_first_realm_ids
            SELECT seed_table, ids.old_id, ids.new_id
            FROM pg_temp.zulip_first_realm_ids AS ids WHERE ids.table_name = 'zerver_usergroup';
        ELSE
            identity_sequence := pg_get_serial_sequence(format('zulip.%I', seed_table), 'id');
            INSERT INTO pg_temp.zulip_first_realm_ids
            SELECT seed_table, (entry->>'id')::bigint, nextval(identity_sequence)
            FROM pg_temp.zulip_realm_template AS template
            CROSS JOIN LATERAL jsonb_array_elements(template.records) AS entries(entry)
            WHERE template.name = seed_table;
        END IF;
    END LOOP;

    FOREACH seed_table IN ARRAY tables LOOP
        SELECT records INTO STRICT seed_rows FROM pg_temp.zulip_realm_template WHERE name = seed_table;
        id_column := CASE WHEN seed_table = 'zerver_namedusergroup' THEN 'usergroup_ptr_id' ELSE 'id' END;
        FOR row_data IN SELECT jsonb_array_elements(seed_rows) LOOP
            SELECT ids.new_id INTO STRICT new_id FROM pg_temp.zulip_first_realm_ids AS ids
            WHERE ids.table_name = seed_table AND ids.old_id = (row_data->>id_column)::bigint;
            -- Copy each foreign key from the generated ID map, including the
            -- named group's shared key, while it still contains the original ID.
            FOR fk IN
                SELECT field.attname AS column_name, target.relname AS target
                FROM pg_catalog.pg_constraint AS constraint_info
                JOIN pg_catalog.pg_attribute AS field
                  ON field.attrelid = constraint_info.conrelid AND field.attnum = constraint_info.conkey[1]
                JOIN pg_catalog.pg_class AS target ON target.oid = constraint_info.confrelid
                WHERE constraint_info.contype = 'f' AND cardinality(constraint_info.conkey) = 1
                  AND constraint_info.conrelid = format('zulip.%I', seed_table)::regclass
            LOOP
                IF row_data->>fk.column_name IS NOT NULL THEN
                    row_data := jsonb_set(row_data, ARRAY[fk.column_name::text], (
                        SELECT to_jsonb(ids.new_id) FROM pg_temp.zulip_first_realm_ids AS ids
                        WHERE ids.table_name = fk.target AND ids.old_id = (row_data->>fk.column_name)::bigint
                    ));
                    IF row_data IS NULL THEN
                        RAISE EXCEPTION 'Missing reference for %.%', seed_table, fk.column_name;
                    END IF;
                END IF;
            END LOOP;
            row_data := row_data || jsonb_build_object(id_column, new_id);

            CASE seed_table
                WHEN 'zerver_realm' THEN
                    row_data := row_data || jsonb_build_object(
                        'uuid', gen_random_uuid(), 'date_created', transaction_timestamp()
                    );
                WHEN 'zerver_stream' THEN
                    row_data := row_data || jsonb_build_object('date_created', transaction_timestamp());
                WHEN 'zerver_userprofile' THEN
                    row_data := row_data || jsonb_build_object(
                        'uuid', gen_random_uuid(), 'date_joined', transaction_timestamp(),
                        'last_login', transaction_timestamp(),
                        'email', 'user' || new_id || '@' || (row_data->>'display_domain')
                    );
                WHEN 'zerver_recipient' THEN
                    SELECT jsonb_set(row_data, '{type_id}', to_jsonb(ids.new_id))
                    INTO STRICT row_data FROM pg_temp.zulip_first_realm_ids AS ids
                    WHERE ids.table_name = 'zerver_stream' AND ids.old_id = (row_data->>'type_id')::bigint
                        AND (row_data->>'type')::integer = 2;
                WHEN 'zerver_onboardingstep' THEN
                    row_data := row_data || jsonb_build_object('timestamp', transaction_timestamp());
                WHEN 'zerver_realmauditlog' THEN
                    row_data := row_data || jsonb_build_object('event_time', transaction_timestamp());
                    FOREACH audit_key IN ARRAY ARRAY['subgroup_ids', 'supergroup_ids'] LOOP
                        IF row_data->'extra_data' ? audit_key THEN
                            SELECT jsonb_agg(ids.new_id ORDER BY ordinal) INTO audit_groups
                            FROM jsonb_array_elements_text(row_data->'extra_data'->audit_key)
                                WITH ORDINALITY AS links(group_id, ordinal)
                            JOIN pg_temp.zulip_first_realm_ids AS ids
                              ON ids.table_name = 'zerver_usergroup' AND ids.old_id = links.group_id::bigint;
                            IF audit_groups IS NULL
                                OR jsonb_array_length(audit_groups) <> jsonb_array_length(row_data->'extra_data'->audit_key)
                            THEN
                                RAISE EXCEPTION 'Missing group reference in audit data';
                            END IF;
                            row_data := jsonb_set(row_data, ARRAY['extra_data', audit_key], audit_groups);
                        END IF;
                    END LOOP;
                ELSE
                    NULL;
            END CASE;
            EXECUTE format(
                'INSERT INTO zulip.%1$I SELECT * FROM jsonb_populate_record(NULL::zulip.%1$I, $1)',
                seed_table
            ) USING row_data;
        END LOOP;
    END LOOP;
END
$create_realm$;
