LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

\set upgrade_system_bot_realm 'zulipinternal'
\getenv upgrade_system_bot_realm ZULIP_SYSTEM_BOT_REALM
SET LOCAL zulip.upgrade_system_bot_realm = :'upgrade_system_bot_realm';

DO $upgrade$
DECLARE
    attachment_storage record;
    bot_realm integer;
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND substring(name FROM '^[0-9]{4}') BETWEEN '0679' AND '0822'
    ) THEN
        RETURN;
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0671_remove_realm_wildcard_mention_policy'
    ) THEN
        RAISE EXCEPTION 'Missing prerequisite zerver migration 0671_remove_realm_wildcard_mention_policy';
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0672_fix_attachment_realm'
    ) THEN
        IF EXISTS (SELECT FROM zulip.zerver_realm) THEN
            SELECT id INTO STRICT bot_realm FROM zulip.zerver_realm
            WHERE string_id = current_setting('zulip.upgrade_system_bot_realm');
            FOR attachment_storage IN SELECT * FROM (VALUES
                ('zerver_attachment', 'zerver_attachment_messages', 'attachment_id', 'zerver_message', 'message_id'),
                ('zerver_archivedattachment', 'zerver_archivedattachment_messages', 'archivedattachment_id',
                    'zerver_archivedmessage', 'archivedmessage_id')
            ) AS storage(attachments, links, attachment_key, messages, message_key) LOOP
                EXECUTE format($backfill$
                    WITH resolved AS (
                        SELECT attachment.id, COALESCE(linked.realm_id, path_realm.id) AS realm_id
                        FROM zulip.%1$I AS attachment
                        LEFT JOIN LATERAL (
                            SELECT message.realm_id FROM zulip.%2$I AS link
                            JOIN zulip.%4$I AS message ON message.id = link.%5$I
                            WHERE link.%3$I = attachment.id ORDER BY message.id LIMIT 1
                        ) AS linked ON true
                        LEFT JOIN LATERAL (
                            SELECT id FROM zulip.zerver_realm
                            WHERE id::text = substring(attachment.path_id FROM '^0*([0-9]+)/')
                        ) AS path_realm ON linked.realm_id IS NULL
                        WHERE attachment.realm_id = $1
                    )
                    UPDATE zulip.%1$I AS attachment SET realm_id = resolved.realm_id
                    FROM resolved WHERE attachment.id = resolved.id
                        AND resolved.realm_id IS NOT NULL AND resolved.realm_id <> $1
                $backfill$, attachment_storage.attachments, attachment_storage.links,
                    attachment_storage.attachment_key, attachment_storage.messages, attachment_storage.message_key)
                USING bot_realm;
            END LOOP;
            SET CONSTRAINTS ALL IMMEDIATE;
            SET CONSTRAINTS ALL DEFERRED;
        END IF;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0672_fix_attachment_realm', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0673_stream_can_subscribe_group'
    ) THEN
        ALTER TABLE zulip.zerver_stream ADD COLUMN can_subscribe_group_id bigint,
            ADD CONSTRAINT zerver_stream_can_subscribe_group__6e6a3b7e_fk_zerver_us
                FOREIGN KEY (can_subscribe_group_id) REFERENCES zulip.zerver_usergroup (id)
                DEFERRABLE INITIALLY DEFERRED;
        CREATE INDEX zerver_stream_can_subscribe_group_id_6e6a3b7e ON zulip.zerver_stream (can_subscribe_group_id);
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0673_stream_can_subscribe_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0674_set_default_for_stream_can_subscribe_group'
    ) THEN
        UPDATE zulip.zerver_stream AS stream SET can_subscribe_group_id = named.usergroup_ptr_id
        FROM zulip.zerver_namedusergroup AS named
        WHERE stream.can_subscribe_group_id IS NULL AND named.realm_id = stream.realm_id
            AND named.name = 'role:nobody' AND named.is_system_group;
        SET CONSTRAINTS ALL IMMEDIATE;
        SET CONSTRAINTS ALL DEFERRED;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0674_set_default_for_stream_can_subscribe_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0675_alter_stream_can_subscribe_group'
    ) THEN
        ALTER TABLE zulip.zerver_stream ALTER COLUMN can_subscribe_group_id SET NOT NULL;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0675_alter_stream_can_subscribe_group', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0676_realm_message_edit_history_visibility_policy'
    ) THEN
        ALTER TABLE zulip.zerver_realm ADD COLUMN message_edit_history_visibility_policy smallint DEFAULT 1 NOT NULL
            CHECK (message_edit_history_visibility_policy >= 0);
        ALTER TABLE zulip.zerver_realm ALTER COLUMN message_edit_history_visibility_policy DROP DEFAULT;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0676_realm_message_edit_history_visibility_policy', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0677_set_default_message_edit_history_visibility_policy'
    ) THEN
        UPDATE zulip.zerver_realm SET message_edit_history_visibility_policy = CASE WHEN allow_edit_history THEN 1 ELSE 3 END;
        SET CONSTRAINTS ALL IMMEDIATE;
        SET CONSTRAINTS ALL DEFERRED;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0677_set_default_message_edit_history_visibility_policy', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0678_remove_realm_allow_edit_history'
    ) THEN
        ALTER TABLE zulip.zerver_realm DROP COLUMN allow_edit_history;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0678_remove_realm_allow_edit_history', clock_timestamp());
    END IF;

    CREATE INDEX IF NOT EXISTS zerver_message_edit_history_id ON zulip.zerver_message (id) WHERE edit_history IS NOT NULL;
    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0679_zerver_message_edit_history_id', clock_timestamp());
END
$upgrade$;
