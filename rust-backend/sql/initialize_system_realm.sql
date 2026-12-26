-- The template has local identifiers for an empty release baseline.
-- The realm and its permission groups reference each other.
SET CONSTRAINTS ALL DEFERRED;

DO $initialize$
DECLARE
    table_name text;
    seed_rows jsonb;
    identity_sequence text;
    next_id bigint;
BEGIN
    FOREACH table_name IN ARRAY ARRAY[
        'zerver_realm', 'zerver_realmuserdefault', 'zerver_usergroup',
        'zerver_namedusergroup', 'zerver_groupgroupmembership',
        'zerver_realmauthenticationmethod', 'zerver_presencesequence', 'zerver_client',
        'zerver_userprofile', 'zerver_usergroupmembership', 'zerver_realmauditlog'
    ] LOOP
        SELECT jsonb_agg(row_data || CASE table_name
            WHEN 'zerver_realm' THEN jsonb_build_object(
                'uuid', gen_random_uuid(), 'date_created', transaction_timestamp()
            )
            WHEN 'zerver_userprofile' THEN jsonb_build_object(
                'uuid', gen_random_uuid(), 'date_joined', transaction_timestamp(),
                'last_login', transaction_timestamp()
            )
            WHEN 'zerver_realmauditlog' THEN jsonb_build_object(
                'event_time', transaction_timestamp()
            )
            ELSE '{}'::jsonb
        END ORDER BY ordinal)
        INTO seed_rows
        FROM pg_temp.zulip_realm_template AS template
        CROSS JOIN LATERAL jsonb_array_elements(template.records)
            WITH ORDINALITY AS ordered_rows(row_data, ordinal)
        WHERE template.name = table_name;

        IF seed_rows IS NULL THEN
            RAISE EXCEPTION 'Missing system realm seed rows for %', table_name;
        END IF;
        EXECUTE format(
            'INSERT INTO zulip.%1$I SELECT * FROM jsonb_populate_recordset(NULL::zulip.%1$I, $1)',
            table_name
        ) USING seed_rows;

        identity_sequence := pg_get_serial_sequence(
            format('zulip.%I', table_name),
            CASE WHEN table_name = 'zerver_namedusergroup' THEN 'usergroup_ptr_id' ELSE 'id' END
        );
        IF identity_sequence IS NOT NULL THEN
            EXECUTE format('SELECT max(id) + 1 FROM zulip.%I', table_name) INTO next_id;
            EXECUTE format('ALTER SEQUENCE %s RESTART WITH %s', identity_sequence, next_id);
        END IF;
    END LOOP;
END
$initialize$;
