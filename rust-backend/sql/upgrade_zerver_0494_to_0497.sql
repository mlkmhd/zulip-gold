LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

DO $upgrade$
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name <> '0517_resort_edit_history'
        AND (name IN ('0001_squashed_0569', '0501_mark_introduce_zulip_view_modals_as_read')
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0497' AND '0500'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0502' AND '0575'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0577' AND '0621'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0623' AND '0638'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0640' AND '0822')
    ) THEN
        RETURN;
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0494_realmuserdefault_automatically_follow_topics_where_mentioned_and_more'
    ) THEN
        RAISE EXCEPTION 'Missing prerequisite zerver migration 0494 for automatic topic following';
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0495_scheduledmessage_read_by_sender'
    ) THEN
        ALTER TABLE zulip.zerver_scheduledmessage ADD COLUMN read_by_sender boolean;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0495_scheduledmessage_read_by_sender', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0496_alter_scheduledmessage_read_by_sender'
    ) THEN
        UPDATE zulip.zerver_scheduledmessage AS job SET read_by_sender = EXISTS (
            SELECT FROM zulip.zerver_client AS client
            JOIN zulip.zerver_userprofile AS sender ON sender.id = job.sender_id
            WHERE client.id = job.sending_client_id AND job.recipient_id <> sender.recipient_id
            AND (lower(client.name) IN (
                'zulipandroid', 'zulipios', 'zulipdesktop', 'zulipmobile', 'zulipelectron', 'zulipterminal',
                'snipe', 'website', 'ios', 'android'
            ) OR lower(client.name) LIKE '%desktop app%')
        ) WHERE job.read_by_sender IS NULL;
        ALTER TABLE zulip.zerver_scheduledmessage ALTER COLUMN read_by_sender SET NOT NULL;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0496_alter_scheduledmessage_read_by_sender', clock_timestamp());
    END IF;

    WITH sorted_history AS (
        SELECT message.id,
            jsonb_agg(edit.value ORDER BY (edit.value->>'timestamp')::numeric DESC, edit.position) AS updated_history
        FROM zulip.zerver_message AS message
        CROSS JOIN LATERAL jsonb_array_elements(message.edit_history::jsonb) WITH ORDINALITY AS edit(value, position)
        WHERE message.edit_history IS NOT NULL AND message.last_edit_time > '2024-02-14 00:00:00+00'::timestamptz
            AND jsonb_array_length(message.edit_history::jsonb) > 1
        GROUP BY message.id
    )
    UPDATE zulip.zerver_message AS message SET edit_history = sorted_history.updated_history::text
    FROM sorted_history WHERE message.id = sorted_history.id
    AND message.edit_history::jsonb <> sorted_history.updated_history;
    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0497_resort_edit_history', clock_timestamp());
END
$upgrade$;
