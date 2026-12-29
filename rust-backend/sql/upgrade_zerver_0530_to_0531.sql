LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

DO $upgrade$
DECLARE
    big_id_tables constant text[] := ARRAY[
        'zerver_archivedattachment_messages', 'zerver_attachment_messages', 'zerver_attachment_scheduled_messages', 'zerver_defaultstreamgroup_streams',
        'zerver_multiuseinvite_streams', 'zerver_preregistrationuser_streams', 'zerver_scheduledemail_users', 'zerver_userprofile_groups',
        'zerver_userprofile_user_permissions', 'zerver_alertword', 'zerver_archivedattachment', 'zerver_archivedreaction',
        'zerver_archivedsubmessage', 'zerver_archivetransaction', 'zerver_attachment', 'zerver_botconfigdata',
        'zerver_botstoragedata', 'zerver_customprofilefield', 'zerver_customprofilefieldvalue', 'zerver_defaultstream',
        'zerver_defaultstreamgroup', 'zerver_draft', 'zerver_emailchangestatus', 'zerver_groupgroupmembership',
        'zerver_huddle', 'zerver_missedmessageemailaddress', 'zerver_multiuseinvite', 'zerver_muteduser',
        'zerver_onboardingstep', 'zerver_preregistrationrealm', 'zerver_preregistrationuser', 'zerver_presencesequence',
        'zerver_pushdevicetoken', 'zerver_reaction', 'zerver_realmauditlog', 'zerver_realmauthenticationmethod',
        'zerver_realmdomain', 'zerver_realmemoji', 'zerver_realmfilter', 'zerver_realmplayground',
        'zerver_realmreactivationstatus', 'zerver_realmuserdefault', 'zerver_scheduledemail', 'zerver_scheduledmessage',
        'zerver_scheduledmessagenotificationemail', 'zerver_service', 'zerver_stream', 'zerver_submessage',
        'zerver_subscription', 'zerver_usergroup', 'zerver_usergroupmembership', 'zerver_userpresence',
        'zerver_userstatus', 'zerver_usertopic'
    ];
    change record;
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND (name = '0001_squashed_0569'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0531' AND '0575'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0577' AND '0621'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0623' AND '0638'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0640' AND '0822')
    ) THEN
        RETURN;
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0530_alter_useractivity_id_alter_useractivityinterval_id'
    ) THEN
        RAISE EXCEPTION 'Missing prerequisite zerver migration 0530_alter_useractivity_id_alter_useractivityinterval_id';
    END IF;

    -- Convert each affected table with one rewrite, including foreign keys to the widened IDs.
    FOR change IN
        WITH RECURSIVE id_columns AS (
            SELECT format('zulip.%I', name)::regclass AS relation, a.attnum
            FROM unnest(big_id_tables) AS names(name)
            JOIN pg_catalog.pg_attribute AS a ON a.attrelid = format('zulip.%I', name)::regclass
            WHERE a.attname = 'id' AND NOT a.attisdropped
        ), affected_columns AS (
            SELECT relation, attnum FROM id_columns
            UNION
            SELECT fk.conrelid, cols.from_attnum
            FROM pg_catalog.pg_constraint AS fk
            CROSS JOIN LATERAL unnest(fk.conkey, fk.confkey) AS cols(from_attnum, to_attnum)
            JOIN affected_columns AS parent ON parent.relation = fk.confrelid AND parent.attnum = cols.to_attnum
            WHERE fk.contype = 'f'
        )
        SELECT cls.relname, string_agg(format('ALTER COLUMN %I TYPE bigint', att.attname), ', '
            ORDER BY att.attnum) AS alterations
        FROM affected_columns
        JOIN pg_catalog.pg_class AS cls ON cls.oid = affected_columns.relation
        JOIN pg_catalog.pg_namespace AS ns ON ns.oid = cls.relnamespace
        JOIN pg_catalog.pg_attribute AS att
            ON att.attrelid = cls.oid AND att.attnum = affected_columns.attnum
        WHERE ns.nspname = 'zulip' AND att.atttypid = 'integer'::regtype
        GROUP BY cls.relname
        ORDER BY cls.relname
    LOOP
        EXECUTE format('ALTER TABLE zulip.%I %s', change.relname, change.alterations);
    END LOOP;

    FOR change IN
        SELECT pg_get_serial_sequence(format('zulip.%I', name), 'id')::regclass AS sequence
        FROM unnest(big_id_tables) AS names(name)
    LOOP
        IF change.sequence IS NULL THEN
            RAISE EXCEPTION 'Missing primary key sequence during zerver migration 0531';
        END IF;
        IF EXISTS (
            SELECT FROM pg_catalog.pg_sequence WHERE seqrelid = change.sequence AND seqtypid <> 'bigint'::regtype
        ) THEN
            EXECUTE format('ALTER SEQUENCE %s AS bigint', change.sequence);
        END IF;
    END LOOP;

    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0531_convert_most_ids_to_bigints', clock_timestamp());
END
$upgrade$;
