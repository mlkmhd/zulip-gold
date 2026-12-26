-- Both migrations convert still-referenced personal recipients in the same way.
CREATE PROCEDURE pg_temp.zulip_convert_personal_recipients()
LANGUAGE plpgsql AS $convert_personal$
DECLARE
    pair record;
    group_hash text;
    group_id bigint;
    group_recipient integer;
    digest_schema name;
    remove_pgcrypto boolean;
    message_table record;
BEGIN
    CREATE TEMP TABLE zulip_personal_targets ON COMMIT DROP AS
    WITH personal AS MATERIALIZED (
        SELECT recipient.id, profile.id AS receiver
        FROM zulip.zerver_recipient AS recipient
        JOIN zulip.zerver_userprofile AS profile ON profile.id = recipient.type_id
        WHERE recipient.type = 1
    ), senders AS (
        SELECT p.id, p.receiver, m.sender_id FROM personal AS p
        JOIN zulip.zerver_message AS m ON m.recipient_id = p.id
        UNION
        SELECT p.id, p.receiver, m.sender_id FROM personal AS p
        JOIN zulip.zerver_archivedmessage AS m ON m.recipient_id = p.id
        UNION
        SELECT p.id, p.receiver, m.sender_id FROM personal AS p
        JOIN zulip.zerver_scheduledmessage AS m ON m.recipient_id = p.id
        UNION
        SELECT p.id, p.receiver, d.user_profile_id FROM personal AS p
        JOIN zulip.zerver_draft AS d ON d.recipient_id = p.id
    )
    SELECT id AS old_recipient, sender_id, least(receiver, sender_id) AS first_user,
           greatest(receiver, sender_id) AS last_user, NULL::integer AS new_recipient
    FROM senders;

    IF EXISTS (SELECT FROM pg_temp.zulip_personal_targets) THEN
        SELECT namespace.nspname INTO digest_schema
        FROM pg_catalog.pg_extension AS extension
        JOIN pg_catalog.pg_namespace AS namespace ON namespace.oid = extension.extnamespace
        WHERE extension.extname = 'pgcrypto';
        remove_pgcrypto := NOT FOUND;
        IF remove_pgcrypto THEN
            CREATE EXTENSION pgcrypto WITH SCHEMA zulip;
            digest_schema := 'zulip';
        END IF;

        CREATE INDEX ON pg_temp.zulip_personal_targets (first_user, last_user);
        FOR pair IN
            SELECT DISTINCT first_user, last_user FROM pg_temp.zulip_personal_targets
            ORDER BY first_user, last_user
        LOOP
            EXECUTE format('SELECT encode(%I.digest($1, ''sha1''), ''hex'')', digest_schema)
            INTO group_hash
            USING CASE WHEN pair.first_user = pair.last_user THEN pair.first_user::text
                       ELSE pair.first_user || ',' || pair.last_user END;

            INSERT INTO zulip.zerver_huddle (huddle_hash, group_size)
            VALUES (group_hash, CASE WHEN pair.first_user = pair.last_user THEN 1 ELSE 2 END)
            ON CONFLICT (huddle_hash) DO UPDATE SET group_size = excluded.group_size
            RETURNING id, recipient_id INTO group_id, group_recipient;

            IF group_recipient IS NULL THEN
                INSERT INTO zulip.zerver_recipient (type_id, type)
                VALUES (group_id, 3) RETURNING id INTO group_recipient;
                UPDATE zulip.zerver_huddle SET recipient_id = group_recipient WHERE id = group_id;
                INSERT INTO zulip.zerver_subscription
                    (recipient_id, user_profile_id, is_user_active, active, is_muted, color, pin_to_top)
                SELECT group_recipient, id, is_active, true, false, '#c2c2c2', false
                FROM zulip.zerver_userprofile WHERE id IN (pair.first_user, pair.last_user)
                ORDER BY id;
            END IF;

            UPDATE pg_temp.zulip_personal_targets SET new_recipient = group_recipient
            WHERE first_user = pair.first_user AND last_user = pair.last_user;
        END LOOP;

        IF remove_pgcrypto THEN
            DROP EXTENSION pgcrypto;
        END IF;

        ANALYZE pg_temp.zulip_personal_targets;
        FOR message_table IN SELECT * FROM (VALUES
            ('zerver_message', 'sender_id'),
            ('zerver_archivedmessage', 'sender_id'),
            ('zerver_scheduledmessage', 'sender_id'),
            ('zerver_draft', 'user_profile_id')
        ) AS tables(name, sender)
        LOOP
            EXECUTE format(
                'UPDATE zulip.%I AS message SET recipient_id = target.new_recipient
                 FROM pg_temp.zulip_personal_targets AS target
                 WHERE message.recipient_id = target.old_recipient AND message.%I = target.sender_id',
                message_table.name, message_table.sender
            );
        END LOOP;
    END IF;

    DROP TABLE pg_temp.zulip_personal_targets;
END
$convert_personal$;
