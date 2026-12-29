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
CREATE TEMP TABLE zulip_import_attachment_links (
    attachment_id bigint NOT NULL,
    message_id bigint NOT NULL,
    old_path text NOT NULL,
    new_path text NOT NULL,
    PRIMARY KEY (message_id, attachment_id)
) ON COMMIT DROP;
CREATE INDEX ON pg_temp.zulip_import_attachment_links (attachment_id);
CREATE TEMP TABLE zulip_import_scheduled_links (
    attachment_id bigint NOT NULL,
    scheduled_id bigint NOT NULL,
    old_path text NOT NULL,
    new_path text NOT NULL,
    PRIMARY KEY (scheduled_id, attachment_id)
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

CREATE FUNCTION pg_temp.import_upload_link(body text, old_path text, new_path text)
RETURNS text LANGUAGE plpgsql IMMUTABLE STRICT AS $rewrite$
DECLARE
    directory text;
    old_link text;
    new_link text;
    result text;
    found_at integer;
    prefix text;
BEGIN
    FOREACH directory IN ARRAY ARRAY['user_uploads/', 'user_uploads/thumbnail/'] LOOP
        old_link := directory || old_path;
        new_link := directory || new_path;
        result := '';
        LOOP
            found_at := strpos(body, old_link);
            IF found_at = 0 THEN
                body := result || body;
                EXIT;
            END IF;
            prefix := left(body, found_at - 1);
            body := substr(body, found_at + char_length(old_link));
            -- Require a whole path or a recognized terminal thumbnail variant.
            IF (directory = 'user_uploads/' AND left(body, 1) ~ '[[:alnum:]_./~%-]')
                OR (directory = 'user_uploads/thumbnail/'
                    AND body !~ '^/[0-9]{1,19}x[0-9]{1,19}(-anim)?\.[[:alnum:]_]+($|[^[:alnum:]_./~%-])')
            THEN
                result := result || prefix || old_link;
            ELSE
                -- Local links can be stored with the source server's origin.
                prefix := regexp_replace(prefix, 'https?://[-[:alnum:].:]+/$', '/');
                result := result || prefix || new_link;
            END IF;
        END LOOP;
    END LOOP;
    RETURN body;
END
$rewrite$;

CREATE FUNCTION pg_temp.import_rendered_mentions(body text)
RETURNS text LANGUAGE plpgsql STABLE STRICT AS $remap$
DECLARE
    tags constant text := $pattern$(<!--(?:[^-]|-(?!->))*-->|<([[:alpha:]][[:alnum:]:-]*)(?=[[:space:]/>])(?:"[^"]*"|'[^']*'|[^"'<>])*>)$pattern$;
    attributes constant text := $pattern$([[:space:]]+([[:alpha:]_][[:alnum:]_.:-]*)(?:[[:space:]]*=[[:space:]]*(?:"([^"]*)"|'([^']*)'|([^[:space:]"'=<>]+)))?)$pattern$;
    result text := '';
    tag text[];
    field text[];
    class_names text[];
    attribute_name text;
    target_table text;
    original_id text;
    imported_id bigint;
    offset_in_tag integer;
    tag_start integer;
    field_start integer;
    delimiter text;
BEGIN
    IF body !~* 'data-(user(-group)?|stream)-id' THEN
        RETURN body;
    END IF;

    FOR tag IN SELECT regexp_matches(body, tags, 'gi') LOOP
        tag_start := strpos(body, tag[1]);
        result := result || left(body, tag_start - 1);
        body := substr(body, tag_start + char_length(tag[1]));
        IF tag[2] IS NULL OR lower(tag[2]) NOT IN ('span', 'a') THEN
            result := result || tag[1];
            CONTINUE;
        END IF;

        -- Tokenize whole attributes so mention-like text in a title stays intact.
        SELECT regexp_split_to_array(coalesce(parts[3], parts[4], parts[5]), '[[:space:]]+')
            INTO class_names
        FROM regexp_matches(tag[1], attributes, 'g') AS parts
        WHERE lower(parts[2]) = 'class'
        LIMIT 1;

        IF lower(tag[2]) = 'span' AND 'user-mention' = ANY(class_names) THEN
            attribute_name := 'data-user-id';
            target_table := 'zerver_userprofile';
        ELSIF lower(tag[2]) = 'span' AND 'user-group-mention' = ANY(class_names) THEN
            attribute_name := 'data-user-group-id';
            target_table := 'zerver_usergroup';
        ELSIF lower(tag[2]) = 'a' AND 'stream' = ANY(class_names) THEN
            attribute_name := 'data-stream-id';
            target_table := 'zerver_stream';
        ELSE
            result := result || tag[1];
            CONTINUE;
        END IF;

        offset_in_tag := 1;
        FOR field IN SELECT regexp_matches(tag[1], attributes, 'g') LOOP
            field_start := offset_in_tag - 1 + strpos(substr(tag[1], offset_in_tag), field[1]);
            offset_in_tag := field_start + char_length(field[1]);
            IF lower(field[2]) <> attribute_name THEN
                CONTINUE;
            END IF;

            original_id := coalesce(field[3], field[4], field[5]);
            IF original_id IS NULL OR original_id !~ '^[0-9]{1,19}$' THEN
                EXIT;
            END IF;
            IF original_id::numeric > 9223372036854775807 THEN
                EXIT;
            END IF;
            SELECT mapped.new_id INTO imported_id FROM pg_temp.zulip_import_ids AS mapped
            WHERE mapped.name = target_table AND mapped.old_id = original_id::bigint;
            IF FOUND THEN
                delimiter := CASE WHEN field[3] IS NOT NULL THEN '"' WHEN field[4] IS NOT NULL THEN '''' ELSE '' END;
                tag[1] := overlay(tag[1] placing
                    substring(field[1] from '^[^=]*=[[:space:]]*') || delimiter || imported_id || delimiter
                    from field_start for char_length(field[1]));
            END IF;
            EXIT;
        END LOOP;
        result := result || tag[1];
    END LOOP;
    RETURN result || body;
END
$remap$;

DO $import$
DECLARE
    private_tables constant text[] := ARRAY[
        'zerver_alertword', 'zerver_botconfigdata', 'zerver_botstoragedata', 'zerver_externalauthid',
        'zerver_muteduser', 'zerver_navigationview', 'zerver_onboardingstep', 'zerver_savedsnippet',
        'zerver_scheduledmessage', 'zerver_service', 'zerver_useractivity', 'zerver_useractivityinterval',
        'zerver_userstatus', 'zerver_usertopic'
    ];
    tables constant text[] := ARRAY[
        'zerver_realm', 'zerver_realmuserdefault', 'zerver_usergroup',
        'zerver_namedusergroup', 'zerver_groupgroupmembership', 'zerver_channelfolder',
        'zerver_stream', 'zerver_recipient', 'zerver_huddle', 'zerver_userprofile',
        'zerver_defaultstream', 'zerver_realmauthenticationmethod', 'zerver_presencesequence',
        'zerver_realmdomain', 'zerver_realmemoji', 'zerver_realmfilter', 'zerver_realmplayground',
        'zerver_customprofilefield', 'zerver_customprofilefieldvalue', 'zerver_usergroupmembership',
        'zerver_subscription', 'zerver_client', 'zerver_message', 'zerver_usermessage',
        'zerver_attachment', 'zerver_reaction', 'zerver_submessage', 'zerver_onboardingusermessage',
        'zerver_realmauditlog', 'zerver_realmexport', 'zerver_userpresence',
        'analytics_realmcount', 'analytics_streamcount', 'analytics_usercount'
    ] || private_tables;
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
    source_realm_id bigint;
    recent_cutoff timestamp with time zone;
    backfill_account_audit boolean;
    created_system_groups boolean;
    audit_time timestamp with time zone;
    audit_last_message_id integer;
    default_emoji_author bigint;
    old_avatar_urls text;
    new_avatar_urls text;
    subdomain text;
    system_realm text;
    allow_private boolean;
    recipient_type integer;
    group_ids jsonb;
    shared_client_id bigint;
    reserved_realm_id bigint;
    upload_link record;
    edit jsonb;
    history jsonb;
    text_field text;
BEGIN
    SELECT setting.value INTO STRICT subdomain
    FROM pg_temp.zulip_import_settings AS setting WHERE setting.name = 'subdomain';
    SELECT setting.value INTO STRICT system_realm
    FROM pg_temp.zulip_import_settings AS setting WHERE setting.name = 'system_realm';
    SELECT setting.value::boolean INTO STRICT allow_private
    FROM pg_temp.zulip_import_settings AS setting WHERE setting.name = 'allow_private';
    SELECT setting.value::bigint INTO reserved_realm_id
    FROM pg_temp.zulip_import_settings AS setting WHERE setting.name = 'reserved_realm_id';
    SELECT setting.value::boolean INTO STRICT created_system_groups
    FROM pg_temp.zulip_import_settings AS setting WHERE setting.name = 'created_system_groups';
    SELECT setting.value::boolean INTO STRICT backfill_account_audit
    FROM pg_temp.zulip_import_settings AS setting WHERE setting.name = 'backfill_account_audit';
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
    IF NOT allow_private AND EXISTS (
        SELECT FROM pg_temp.zulip_import_rows WHERE name = 'zerver_huddle' OR name = ANY(private_tables)
    ) THEN
        RAISE EXCEPTION 'Public archives cannot import private organization data';
    END IF;

    IF backfill_account_audit THEN
        -- The subscription event uses the server-wide message ID before loading the archive's messages.
        SELECT coalesce(max(id), -1) INTO audit_last_message_id FROM zulip.zerver_message;
    END IF;

    FOREACH table_name IN ARRAY tables LOOP
        IF table_name = 'zerver_realm' AND reserved_realm_id IS NOT NULL THEN
            INSERT INTO pg_temp.zulip_import_ids
            SELECT table_name, (data->>'id')::bigint, reserved_realm_id
            FROM pg_temp.zulip_import_rows WHERE name = table_name;
        ELSIF table_name = 'zerver_userprofile' THEN
            INSERT INTO pg_temp.zulip_import_ids
            SELECT table_name, (source_profile.data->>'id')::bigint,
                coalesce(avatar.new_id, nextval(pg_get_serial_sequence('zulip.zerver_userprofile', 'id')))
            FROM pg_temp.zulip_import_rows AS source_profile
            LEFT JOIN pg_temp.zulip_import_avatar_ids AS avatar ON avatar.old_id = (source_profile.data->>'id')::bigint
            WHERE source_profile.name = table_name
            ORDER BY (source_profile.data->>'id')::bigint;
        ELSIF table_name = 'zerver_namedusergroup' THEN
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
    SELECT old_id, '/user_avatars/' || old_id || '/', '/user_avatars/' || new_id || '/'
    INTO STRICT source_realm_id, old_avatar_urls, new_avatar_urls
    FROM pg_temp.zulip_import_ids WHERE name = 'zerver_realm';

    INSERT INTO pg_temp.zulip_import_attachment_links
    SELECT (a.data->>'id')::bigint, archived_message.id::bigint, a.data->>'source_path_id', a.data->>'path_id'
    FROM pg_temp.zulip_import_rows AS a
    CROSS JOIN LATERAL jsonb_array_elements_text(a.data->'messages') AS archived_message(id)
    WHERE a.name = 'zerver_attachment';

    IF allow_private THEN
        INSERT INTO pg_temp.zulip_import_scheduled_links
        SELECT (a.data->>'id')::bigint, scheduled.id::bigint, a.data->>'source_path_id', a.data->>'path_id'
        FROM pg_temp.zulip_import_rows a
        CROSS JOIN LATERAL jsonb_array_elements_text(
            coalesce(nullif(a.data->'scheduled_messages', 'null'::jsonb), '[]'::jsonb)
        ) AS scheduled(id)
        WHERE a.name = 'zerver_attachment';
    END IF;
    IF EXISTS (
        SELECT FROM pg_temp.zulip_import_rows AS a WHERE a.name = 'zerver_attachment'
        AND NOT EXISTS (
            SELECT FROM pg_temp.zulip_import_attachment_links AS l WHERE l.attachment_id = (a.data->>'id')::bigint
        )
        AND NOT EXISTS (
            SELECT FROM pg_temp.zulip_import_scheduled_links AS l WHERE l.attachment_id = (a.data->>'id')::bigint
        )
    ) THEN
        RAISE EXCEPTION 'Every imported attachment must be linked to a message';
    END IF;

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
                    source := source || jsonb_build_object(
                        'string_id', subdomain, 'uuid', gen_random_uuid(),
                        'uuid_owner_secret', 'zuliprealm_' || replace(gen_random_uuid()::text, '-', ''),
                        'plan_type', 1, 'max_invites', NULL, 'message_visibility_limit', NULL,
                        'first_visible_message_id', 0, 'push_notifications_enabled', false,
                        'push_notifications_enabled_end_timestamp', NULL,
                        'scheduled_deletion_date', NULL, 'demo_organization_scheduled_deletion_date', NULL
                    );
                WHEN 'zerver_namedusergroup' THEN
                    source := source || jsonb_build_object(
                        'usergroup_ptr', source->'id', 'realm', source->'realm_for_sharding'
                    );
                    IF created_system_groups THEN
                        source := source || jsonb_build_object('date_created', statement_timestamp());
                    END IF;
                WHEN 'zerver_stream' THEN
                    source := source || jsonb_build_object('first_message_id', NULL, 'subscriber_count', 0);
                WHEN 'zerver_userprofile' THEN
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
                    recipient_type := (source->>'type')::integer;
                    IF recipient_type IS DISTINCT FROM 2 AND (NOT allow_private OR recipient_type IS DISTINCT FROM 3) THEN
                        RAISE EXCEPTION 'Unsupported recipient type for this import';
                    END IF;
                    source := jsonb_set(source, '{type_id}', to_jsonb(
                        pg_temp.import_identifier(CASE WHEN recipient_type = 2 THEN 'zerver_stream' ELSE 'zerver_huddle' END,
                            (source->>'type_id')::bigint)
                    ));
                WHEN 'zerver_subscription' THEN
                    IF source->>'is_user_active' IS NULL THEN
                        source := source || '{"is_user_active":false}'::jsonb;
                    END IF;
                WHEN 'zerver_message' THEN
                    IF coalesce(source->>'realm_id', source->>'realm') IS NULL THEN
                        source := source || jsonb_build_object('realm_id', source_realm_id);
                    END IF;
                    SELECT (r.data->>'type')::integer INTO STRICT recipient_type
                    FROM pg_temp.zulip_import_rows r WHERE r.name = 'zerver_recipient'
                        AND r.data->>'id' = coalesce(source->>'recipient_id', source->>'recipient');
                    IF (source->>'is_channel_message')::boolean IS DISTINCT FROM (recipient_type = 2) THEN
                        RAISE EXCEPTION 'Imported message type differs from its recipient';
                    END IF;
                    source := source || jsonb_build_object('search_tsvector', NULL, 'has_attachment', EXISTS (
                        SELECT FROM pg_temp.zulip_import_attachment_links AS l
                        WHERE l.message_id = (source->>'id')::bigint
                    ));
                    IF source->>'rendered_content' IS NOT NULL THEN
                        source := jsonb_set(source, '{rendered_content}', to_jsonb(pg_temp.import_rendered_mentions(replace(
                            source->>'rendered_content', old_avatar_urls || 'emoji/', new_avatar_urls || 'emoji/'
                        ))));
                    END IF;
                    FOR upload_link IN SELECT old_path, new_path FROM pg_temp.zulip_import_attachment_links AS l
                        WHERE l.message_id = (source->>'id')::bigint ORDER BY char_length(old_path) DESC
                    LOOP
                        FOREACH text_field IN ARRAY ARRAY['content', 'rendered_content'] LOOP
                            IF source->>text_field IS NOT NULL THEN
                                source := jsonb_set(source, ARRAY[text_field], to_jsonb(
                                    pg_temp.import_upload_link(source->>text_field, upload_link.old_path, upload_link.new_path)
                                ));
                            END IF;
                        END LOOP;
                    END LOOP;
                    IF nullif(source->>'edit_history', '') IS NOT NULL THEN
                        history := '[]'::jsonb;
                        FOR edit IN SELECT jsonb_array_elements((source->>'edit_history')::jsonb) LOOP
                            IF edit->>'user_id' IS NOT NULL THEN
                                edit := jsonb_set(edit, '{user_id}', to_jsonb(
                                    pg_temp.import_identifier('zerver_userprofile', (edit->>'user_id')::bigint)
                                ));
                            END IF;
                            IF edit->>'prev_rendered_content' IS NOT NULL THEN
                                edit := jsonb_set(edit, '{prev_rendered_content}', to_jsonb(pg_temp.import_rendered_mentions(replace(
                                    edit->>'prev_rendered_content', old_avatar_urls || 'emoji/', new_avatar_urls || 'emoji/'
                                ))));
                            END IF;
                            FOR upload_link IN SELECT old_path, new_path FROM pg_temp.zulip_import_attachment_links AS l
                                WHERE l.message_id = (source->>'id')::bigint ORDER BY char_length(old_path) DESC
                            LOOP
                                FOREACH text_field IN ARRAY ARRAY['prev_content', 'prev_rendered_content'] LOOP
                                    IF edit->>text_field IS NOT NULL THEN
                                        edit := jsonb_set(edit, ARRAY[text_field], to_jsonb(
                                            pg_temp.import_upload_link(edit->>text_field, upload_link.old_path, upload_link.new_path)
                                        ));
                                    END IF;
                                END LOOP;
                            END LOOP;
                            history := history || jsonb_build_array(edit);
                        END LOOP;
                        source := jsonb_set(source, '{edit_history}', to_jsonb(history::text));
                    END IF;
                WHEN 'zerver_attachment' THEN
                    source := source || jsonb_build_object('is_realm_public', false, 'is_web_public', false);
                WHEN 'zerver_scheduledmessage' THEN
                    source := source || jsonb_build_object('has_attachment', EXISTS (
                        SELECT FROM pg_temp.zulip_import_scheduled_links link
                        WHERE link.scheduled_id = (source->>'id')::bigint
                    ));
                    IF source->>'rendered_content' IS NOT NULL THEN
                        source := jsonb_set(source, '{rendered_content}', to_jsonb(pg_temp.import_rendered_mentions(replace(
                            source->>'rendered_content', old_avatar_urls || 'emoji/', new_avatar_urls || 'emoji/'
                        ))));
                    END IF;
                    FOR upload_link IN SELECT old_path, new_path FROM pg_temp.zulip_import_scheduled_links link
                        WHERE link.scheduled_id = (source->>'id')::bigint ORDER BY char_length(old_path) DESC
                    LOOP
                        FOREACH text_field IN ARRAY ARRAY['content', 'rendered_content'] LOOP
                            IF source->>text_field IS NOT NULL THEN
                                source := jsonb_set(source, ARRAY[text_field], to_jsonb(
                                    pg_temp.import_upload_link(source->>text_field, upload_link.old_path, upload_link.new_path)
                                ));
                            END IF;
                        END LOOP;
                    END LOOP;
                WHEN 'zerver_service' THEN
                    source := source || jsonb_build_object('token', replace(gen_random_uuid()::text, '-', ''));
                WHEN 'zerver_realmemoji' THEN
                    IF source->>'author_id' IS NULL AND source->>'author' IS NULL THEN
                        IF default_emoji_author IS NULL THEN
                            SELECT mapped.old_id INTO default_emoji_author
                            FROM zulip.zerver_userprofile AS profile
                            JOIN pg_temp.zulip_import_ids AS mapped ON mapped.name = 'zerver_userprofile'
                                AND mapped.new_id = profile.id
                            WHERE profile.realm_id = realm_id_new AND profile.role = 100
                            ORDER BY profile.is_active DESC, profile.id
                            LIMIT 1;
                            IF NOT FOUND THEN
                                RAISE EXCEPTION 'Expected an imported organization owner for custom emoji';
                            END IF;
                        END IF;
                        source := source || jsonb_build_object('author_id', default_emoji_author);
                    END IF;
                WHEN 'zerver_reaction', 'zerver_userstatus' THEN
                    IF source->>'reaction_type' = 'realm_emoji' THEN
                        source := jsonb_set(source, '{emoji_code}', to_jsonb(
                            pg_temp.import_identifier('zerver_realmemoji', (source->>'emoji_code')::bigint)::text
                        ));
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

    INSERT INTO zulip.zerver_imageattachment
        (path_id, realm_id, content_type, original_width_px, original_height_px, frames, thumbnail_metadata)
    SELECT attachment.path_id, attachment.realm_id, attachment.content_type,
        (image.metadata->>'width')::integer, (image.metadata->>'height')::integer,
        (image.metadata->>'frames')::integer, '[]'::jsonb
    FROM pg_temp.zulip_import_images AS image
    JOIN zulip.zerver_attachment AS attachment ON attachment.path_id=image.path_id
        AND attachment.realm_id=realm_id_new;

    INSERT INTO zulip.zerver_presencesequence (realm_id, last_update_id)
    SELECT realm_id_new, 0
    WHERE NOT EXISTS (SELECT FROM zulip.zerver_presencesequence AS sequence
        WHERE sequence.realm_id = realm_id_new);

    IF NOT allow_private AND EXISTS (
        SELECT FROM zulip.zerver_message AS m JOIN zulip.zerver_recipient AS r ON r.id = m.recipient_id
        JOIN zulip.zerver_stream AS s ON r.type = 2 AND s.id = r.type_id
        WHERE m.realm_id = realm_id_new AND s.invite_only
    ) THEN
        RAISE EXCEPTION 'Public archives cannot import messages in private channels';
    END IF;

    IF allow_private AND EXISTS (
        SELECT FROM pg_temp.zulip_import_ids AS mapped
        JOIN zulip.zerver_recipient AS recipient ON recipient.id = mapped.new_id
        WHERE mapped.name = 'zerver_recipient' AND recipient.type = 3
            AND NOT EXISTS (SELECT FROM zulip.zerver_huddle h
                WHERE h.id = recipient.type_id AND h.recipient_id = recipient.id)
    ) THEN
        RAISE EXCEPTION 'Imported direct conversation has mismatched recipient';
    END IF;

    IF allow_private AND EXISTS (
        SELECT FROM pg_temp.zulip_import_ids AS mapped
        JOIN zulip.zerver_huddle AS h ON h.id = mapped.new_id
        WHERE mapped.name = 'zerver_huddle'
            AND NOT EXISTS (SELECT FROM zulip.zerver_recipient recipient
                WHERE recipient.id = h.recipient_id AND recipient.type = 3 AND recipient.type_id = h.id)
    ) THEN
        RAISE EXCEPTION 'Imported direct conversation is missing its recipient';
    END IF;

    IF allow_private AND EXISTS (
        SELECT FROM zulip.zerver_message AS m
        JOIN zulip.zerver_recipient AS recipient ON recipient.id = m.recipient_id
        WHERE m.realm_id = realm_id_new AND recipient.type = 3
            AND NOT EXISTS (SELECT FROM zulip.zerver_subscription subscriber
                WHERE subscriber.recipient_id = m.recipient_id AND subscriber.user_profile_id = m.sender_id)
    ) THEN
        RAISE EXCEPTION 'Imported direct message sender is outside the conversation';
    END IF;

    INSERT INTO zulip.zerver_attachment_messages (attachment_id, message_id)
    SELECT pg_temp.import_identifier('zerver_attachment', attachment_id),
        pg_temp.import_identifier('zerver_message', message_id)
    FROM pg_temp.zulip_import_attachment_links;

    INSERT INTO zulip.zerver_attachment_scheduled_messages (attachment_id, scheduledmessage_id)
    SELECT pg_temp.import_identifier('zerver_attachment', attachment_id),
        pg_temp.import_identifier('zerver_scheduledmessage', scheduled_id)
    FROM pg_temp.zulip_import_scheduled_links;

    UPDATE zulip.zerver_attachment AS a SET
        is_realm_public = visibility.realm_public, is_web_public = visibility.web_public
    FROM (
        SELECT am.attachment_id, bool_or(NOT s.invite_only) AS realm_public,
            bool_or(s.is_web_public) AS web_public
        FROM zulip.zerver_attachment_messages AS am
        JOIN zulip.zerver_message AS m ON m.id = am.message_id AND m.realm_id = realm_id_new
        JOIN zulip.zerver_stream AS s ON s.recipient_id = m.recipient_id
        GROUP BY am.attachment_id
    ) AS visibility
    WHERE a.id = visibility.attachment_id AND a.realm_id = realm_id_new;

    UPDATE zulip.zerver_subscription AS subscription
    SET is_user_active = CASE WHEN profile.realm_id = realm_id_new THEN profile.is_active ELSE true END
    FROM pg_temp.zulip_import_ids AS mapped, zulip.zerver_userprofile AS profile
    WHERE mapped.name = 'zerver_subscription' AND mapped.new_id = subscription.id
        AND profile.id = subscription.user_profile_id
        AND subscription.is_user_active IS DISTINCT FROM (
            CASE WHEN profile.realm_id = realm_id_new THEN profile.is_active ELSE true END
        );

    UPDATE zulip.zerver_stream AS s SET
        first_message_id = (SELECT min(m.id) FROM zulip.zerver_message AS m WHERE m.recipient_id = s.recipient_id),
        subscriber_count = (SELECT count(*) FROM zulip.zerver_subscription AS sub
            WHERE sub.recipient_id = s.recipient_id AND sub.active AND sub.is_user_active)
    WHERE s.realm_id = realm_id_new;
    recent_cutoff := clock_timestamp() - interval '4320 hours';
    UPDATE zulip.zerver_stream AS s SET is_recently_active = false
    FROM zulip.zerver_realm AS r
    WHERE r.id = realm_id_new AND NOT r.deactivated AND s.realm_id = r.id AND s.is_recently_active
        AND NOT EXISTS (
            SELECT FROM zulip.zerver_message AS m
            JOIN zulip.zerver_recipient AS recipient ON recipient.id = m.recipient_id
            WHERE m.realm_id = r.id AND recipient.type = 2 AND recipient.type_id = s.id
              AND m.date_sent >= recent_cutoff
        );

    INSERT INTO zulip.zerver_realmauditlog (realm_id, event_type, event_time, extra_data, backfilled)
    SELECT realm_id_new, 204, clock_timestamp(),
        jsonb_build_object('1', coalesce((archived.data->>'plan_type')::int, 1), '2', 1), false
    FROM pg_temp.zulip_import_rows AS archived WHERE archived.name = 'zerver_realm';

    IF backfill_account_audit THEN
        audit_time := clock_timestamp();
        INSERT INTO zulip.zerver_realmauditlog
            (realm_id, event_type, event_time, event_last_message_id, acting_user_id,
             modified_user_id, modified_stream_id, extra_data, backfilled)
        SELECT realm_id_new, 301, audit_time, audit_last_message_id, sub.user_profile_id,
            sub.user_profile_id, stream.id, '{}', false
        FROM pg_temp.zulip_import_ids AS mapped
        JOIN zulip.zerver_subscription AS sub ON mapped.new_id = sub.id
        JOIN zulip.zerver_stream AS stream ON stream.recipient_id = sub.recipient_id
            AND stream.realm_id = realm_id_new
        WHERE mapped.name = 'zerver_subscription';

        INSERT INTO zulip.zerver_realmauditlog
            (realm_id, event_type, event_time, modified_user_id, extra_data, backfilled)
        SELECT realm_id_new, event.type, event.time, profile.id, '{}', true
        FROM zulip.zerver_userprofile AS profile
        CROSS JOIN LATERAL (VALUES (101, profile.date_joined), (103, audit_time)) AS event(type, time)
        WHERE profile.realm_id = realm_id_new AND (event.type = 101 OR NOT profile.is_active);
    END IF;

    INSERT INTO zulip.zerver_realmauditlog (realm_id, event_type, event_time, extra_data, backfilled)
    SELECT realm_id_new, 215, realm.date_created, '{}', true
    FROM zulip.zerver_realm AS realm WHERE realm.id = realm_id_new
        AND NOT EXISTS (
            SELECT FROM zulip.zerver_realmauditlog AS log
            WHERE log.realm_id = realm_id_new AND log.event_type = 215
        );

    IF created_system_groups THEN
        audit_time := clock_timestamp();
        INSERT INTO zulip.zerver_realmauditlog
            (realm_id, event_type, event_time, modified_user_group_id, extra_data, backfilled)
        SELECT realm_id_new, 701, audit_time, named.usergroup_ptr_id, '{}', false
        FROM zulip.zerver_namedusergroup AS named WHERE named.realm_id = realm_id_new;

        INSERT INTO zulip.zerver_realmauditlog
            (realm_id, event_type, event_time, modified_user_group_id, extra_data, backfilled)
        SELECT realm_id_new, item.event_type, audit_time, item.group_id,
            jsonb_build_object(item.data_key, jsonb_build_array(item.related_id)), false
        FROM zulip.zerver_groupgroupmembership AS edge
        JOIN zulip.zerver_namedusergroup AS parent ON parent.usergroup_ptr_id = edge.supergroup_id
            AND parent.realm_id = realm_id_new
        CROSS JOIN LATERAL (VALUES
            (705, 'subgroup_ids', edge.supergroup_id, edge.subgroup_id),
            (707, 'supergroup_ids', edge.subgroup_id, edge.supergroup_id)
        ) AS item(event_type, data_key, group_id, related_id);

        IF EXISTS (SELECT FROM zulip.zerver_userprofile AS profile
            WHERE profile.realm_id = realm_id_new AND profile.role NOT IN (100, 200, 300, 400, 600))
        THEN
            RAISE EXCEPTION 'Archive contains an unknown account role';
        END IF;

        WITH memberships AS (
            INSERT INTO zulip.zerver_usergroupmembership (user_profile_id, user_group_id)
            SELECT profile.id, named.usergroup_ptr_id
            FROM zulip.zerver_userprofile AS profile
            JOIN zulip.zerver_realm AS realm ON realm.id = profile.realm_id
            JOIN zulip.zerver_namedusergroup AS named ON named.realm_id = realm.id AND (
                named.name = CASE profile.role
                    WHEN 100 THEN 'role:owners'
                    WHEN 200 THEN 'role:administrators'
                    WHEN 300 THEN 'role:moderators'
                    WHEN 400 THEN 'role:members'
                    WHEN 600 THEN 'role:everyone'
                END OR (named.name = 'role:fullmembers' AND profile.role = 400
                    AND profile.date_joined <= audit_time - realm.waiting_period_threshold * interval '86400 seconds')
            )
            WHERE realm.id = realm_id_new
            RETURNING user_profile_id, user_group_id
        )
        INSERT INTO zulip.zerver_realmauditlog
            (realm_id, event_type, event_time, modified_user_id, modified_user_group_id, extra_data, backfilled)
        SELECT realm_id_new, 703, audit_time, user_profile_id, user_group_id, '{}', false
        FROM memberships;
    END IF;

    -- Record the current accounts after remapping the source organization and groups.
    WITH RECURSIVE workplace_group AS (
        SELECT r.workplace_users_group_id AS id, named.name AS role_name
        FROM zulip.zerver_realm AS r
        LEFT JOIN zulip.zerver_namedusergroup AS named
            ON named.usergroup_ptr_id = r.workplace_users_group_id AND named.realm_id = r.id
            AND named.is_system_group
        WHERE r.id = realm_id_new
    ), groups(id) AS (
        SELECT id FROM workplace_group
        UNION
        SELECT membership.subgroup_id FROM zulip.zerver_groupgroupmembership AS membership
        JOIN groups ON membership.supergroup_id = groups.id
    ), counts AS (
        SELECT count(*) FILTER (WHERE NOT is_bot AND role=100) AS owners,
            count(*) FILTER (WHERE NOT is_bot AND role=200) AS administrators,
            count(*) FILTER (WHERE NOT is_bot AND role=300) AS moderators,
            count(*) FILTER (WHERE NOT is_bot AND role=400) AS members,
            count(*) FILTER (WHERE NOT is_bot AND role=600) AS guests,
            count(*) FILTER (WHERE is_bot) AS bots
        FROM zulip.zerver_userprofile WHERE realm_id = realm_id_new AND is_active
    ), totals AS (
        SELECT *, owners + administrators + moderators + members + guests AS humans FROM counts
    ), workplace AS (
        SELECT CASE workplace_group.role_name
            WHEN 'role:nobody' THEN 0
            WHEN 'role:owners' THEN owners
            WHEN 'role:administrators' THEN owners + administrators
            WHEN 'role:moderators' THEN owners + administrators + moderators
            WHEN 'role:members' THEN humans - guests
            WHEN 'role:everyone' THEN humans
            WHEN 'role:internet' THEN humans
            ELSE (
                SELECT count(DISTINCT member.id) FROM groups
                JOIN zulip.zerver_usergroupmembership AS membership ON membership.user_group_id = groups.id
                JOIN zulip.zerver_userprofile AS member ON member.id = membership.user_profile_id
                WHERE member.realm_id = realm_id_new AND member.is_active AND NOT member.is_bot
            ) END AS total
        FROM workplace_group CROSS JOIN totals
    )
    INSERT INTO zulip.zerver_realmauditlog (realm_id, event_type, event_time, extra_data, backfilled)
    SELECT realm_id_new, 229, clock_timestamp(), jsonb_build_object(
        'import_source', (SELECT setting.value FROM pg_temp.zulip_import_settings AS setting
                          WHERE setting.name = 'import_source'),
        '10', jsonb_build_object(
            '11', jsonb_build_object('100', owners, '200', administrators, '300', moderators,
                '400', members, '600', guests, 'workplace_users', workplace.total,
                'non_workplace_users', humans - workplace.total),
            '12', bots
        )
    ), false FROM totals CROSS JOIN workplace;
    RAISE NOTICE 'Imported organization % with ID %', subdomain, realm_id_new;
END
$import$;
