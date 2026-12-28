LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

DO $upgrade$
DECLARE
    archived record;
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND (name = '0621_remove_realm_edit_topic_policy'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0623' AND '0638'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0640' AND '0822')
    ) THEN
        RETURN;
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0616_userprofile_can_change_user_emails'
    ) OR NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0622_backfill_imageattachment_again'
    ) THEN
        RAISE EXCEPTION 'Missing prerequisite zerver migrations 0616 and 0622';
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0617_remove_prefix_from_archived_streams'
    ) THEN
        -- Both forms of legacy names have the same separator before the old name.
        FOR archived IN
            SELECT id, realm_id, substring(name FROM strpos(name, '!DEACTIVATED:') + length('!DEACTIVATED:')) AS new_name
            FROM zulip.zerver_stream WHERE deactivated AND strpos(name, '!DEACTIVATED:') > 0
            ORDER BY id
        LOOP
            IF NOT EXISTS (
                SELECT FROM zulip.zerver_stream WHERE realm_id = archived.realm_id
                AND upper(name) = upper(archived.new_name)
            ) THEN
                UPDATE zulip.zerver_stream SET name = archived.new_name WHERE id = archived.id;
            END IF;
        END LOOP;
        SET CONSTRAINTS ALL IMMEDIATE;
        SET CONSTRAINTS ALL DEFERRED;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0617_remove_prefix_from_archived_streams', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0618_realm_can_move_messages_between_topics_group'
    ) THEN
        ALTER TABLE zulip.zerver_realm ADD COLUMN can_move_messages_between_topics_group_id bigint,
            ADD CONSTRAINT zerver_realm_can_move_messages_be_894ec9a1_fk_zerver_us
                FOREIGN KEY (can_move_messages_between_topics_group_id) REFERENCES zulip.zerver_usergroup (id)
                DEFERRABLE INITIALLY DEFERRED;
        CREATE INDEX zerver_realm_can_move_messages_between_topics_group_id_894ec9a1
            ON zulip.zerver_realm (can_move_messages_between_topics_group_id);
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0618_realm_can_move_messages_between_topics_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0619_set_default_value_for_can_move_messages_between_topics_group'
    ) THEN
        UPDATE zulip.zerver_realm AS realm SET can_move_messages_between_topics_group_id = named.usergroup_ptr_id
        FROM zulip.zerver_namedusergroup AS named
        JOIN (VALUES (1, 'role:members'), (2, 'role:administrators'), (3, 'role:fullmembers'),
                     (4, 'role:moderators'), (5, 'role:everyone'), (6, 'role:nobody')) AS policies(value, name) USING (name)
        WHERE realm.can_move_messages_between_topics_group_id IS NULL AND named.realm_id = realm.id
            AND named.is_system_group AND realm.edit_topic_policy = policies.value;
        SET CONSTRAINTS ALL IMMEDIATE;
        SET CONSTRAINTS ALL DEFERRED;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0619_set_default_value_for_can_move_messages_between_topics_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0620_alter_realm_can_move_messages_between_topics_group'
    ) THEN
        ALTER TABLE zulip.zerver_realm ALTER COLUMN can_move_messages_between_topics_group_id SET NOT NULL;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0620_alter_realm_can_move_messages_between_topics_group', clock_timestamp());
    END IF;

    ALTER TABLE zulip.zerver_realm DROP COLUMN edit_topic_policy;
    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0621_remove_realm_edit_topic_policy', clock_timestamp());
END
$upgrade$;
