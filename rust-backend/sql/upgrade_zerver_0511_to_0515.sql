LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

DO $upgrade$
DECLARE
    reference record;
    old_constraint text;
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name <> '0517_resort_edit_history'
        AND (name = '0001_squashed_0569'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0515' AND '0575'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0577' AND '0621'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0623' AND '0638'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0640' AND '0822')
    ) THEN
        RETURN;
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0511_stream_creator'
    ) THEN
        RAISE EXCEPTION 'Missing prerequisite zerver migration 0511_stream_creator';
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0512_namedusergroup'
    ) THEN
        CREATE TABLE zulip.zerver_namedusergroup (
            usergroup_ptr_id integer PRIMARY KEY,
            name varchar(100) NOT NULL,
            description text NOT NULL,
            is_system_group boolean NOT NULL,
            can_mention_group_id integer NOT NULL,
            realm_id integer NOT NULL,
            CONSTRAINT zerver_namedusergrou_usergroup_ptr_id_684bf3ca_fk_zerver_us
                FOREIGN KEY (usergroup_ptr_id) REFERENCES zulip.zerver_usergroup(id) DEFERRABLE INITIALLY DEFERRED,
            CONSTRAINT zerver_namedusergrou_can_mention_group_id_39bf278e_fk_zerver_us
                FOREIGN KEY (can_mention_group_id) REFERENCES zulip.zerver_usergroup(id) DEFERRABLE INITIALLY DEFERRED,
            CONSTRAINT zerver_namedusergroup_realm_id_f1b966ff_fk_zerver_realm_id
                FOREIGN KEY (realm_id) REFERENCES zulip.zerver_realm(id) DEFERRABLE INITIALLY DEFERRED,
            CONSTRAINT zerver_namedusergroup_realm_id_name_419247c4_uniq UNIQUE (realm_id, name)
        );
        CREATE INDEX zerver_namedusergroup_can_mention_group_id_39bf278e
            ON zulip.zerver_namedusergroup (can_mention_group_id);
        CREATE INDEX zerver_namedusergroup_realm_id_f1b966ff ON zulip.zerver_namedusergroup (realm_id);
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0512_namedusergroup', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0513_copy_groups_data_to_named_user_group'
    ) THEN
        INSERT INTO zulip.zerver_namedusergroup (
            usergroup_ptr_id, realm_id, name, description, is_system_group, can_mention_group_id
        )
        SELECT id, realm_id, name, description, is_system_group, can_mention_group_id
        FROM zulip.zerver_usergroup WHERE id > 0
        ON CONFLICT (usergroup_ptr_id) DO UPDATE SET
            name = excluded.name, description = excluded.description, can_mention_group_id = excluded.can_mention_group_id;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0513_copy_groups_data_to_named_user_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0514_update_usergroup_foreign_keys_to_namedusergroup'
    ) THEN
        SET CONSTRAINTS ALL IMMEDIATE;
        FOR reference IN SELECT * FROM (VALUES
            ('zerver_realmauditlog', 'modified_user_group_id', 'zerver_realmauditlog_modified_user_group__56329312_fk_zerver_na'),
            ('zerver_scheduledmessagenotificationemail', 'mentioned_user_group_id', 'zerver_scheduledmess_mentioned_user_group_6c2b438d_fk_zerver_na'),
            ('zerver_groupgroupmembership', 'subgroup_id', 'zerver_groupgroupmem_subgroup_id_3ec521bb_fk_zerver_na')
        ) AS references_to_group(table_name, column_name, constraint_name)
        LOOP
            SELECT fk.conname INTO STRICT old_constraint FROM pg_catalog.pg_constraint AS fk
            JOIN pg_catalog.pg_attribute AS column_info
                ON column_info.attrelid = fk.conrelid AND fk.conkey = ARRAY[column_info.attnum]
            WHERE fk.contype = 'f' AND fk.confrelid = 'zulip.zerver_usergroup'::regclass
                AND fk.conrelid = format('zulip.%I', reference.table_name)::regclass
                AND column_info.attname = reference.column_name;
            EXECUTE format(
                'ALTER TABLE zulip.%I DROP CONSTRAINT %I, ADD CONSTRAINT %I
                FOREIGN KEY (%I) REFERENCES zulip.zerver_namedusergroup(usergroup_ptr_id) DEFERRABLE INITIALLY DEFERRED',
                reference.table_name, old_constraint, reference.constraint_name, reference.column_name
            );
        END LOOP;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0514_update_usergroup_foreign_keys_to_namedusergroup', clock_timestamp());
    END IF;

    -- The named model already uses the final database column names.
    ALTER TABLE zulip.zerver_usergroup
        DROP COLUMN can_mention_group_id, DROP COLUMN description, DROP COLUMN is_system_group, DROP COLUMN name;
    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0515_rename_named_group_can_mention_group_namedusergroup_can_mention_group_and_more', clock_timestamp());
    SET CONSTRAINTS ALL DEFERRED;
END
$upgrade$;
