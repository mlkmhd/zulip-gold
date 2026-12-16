pub(crate) const RESCHEDULE_SQL: &str = "
    WITH locked AS MATERIALIZED (
        SELECT id, delivered, failed
        FROM zulip.zerver_scheduledmessage
        WHERE id = %s AND sender_id = %s AND delivery_type = %s
        FOR NO KEY UPDATE
    ), updated AS (
        UPDATE zulip.zerver_scheduledmessage AS message
        SET scheduled_timestamp = %s,
            sending_client_id = %s,
            failed = false,
            failure_message = CASE WHEN locked.failed THEN NULL ELSE message.failure_message END
        FROM locked
        WHERE message.id = locked.id AND NOT locked.delivered
        RETURNING message.id
    )
    SELECT CASE
        WHEN EXISTS (SELECT 1 FROM updated) THEN 'updated'
        WHEN EXISTS (SELECT 1 FROM locked WHERE delivered) THEN 'delivered'
        WHEN EXISTS (SELECT 1 FROM locked) THEN 'not_updated'
        ELSE 'missing'
    END
";
