-- Claim queue entries and lock their live messages in ID order, as the
-- PostgreSQL text-search maintenance task does on a legacy installation.
WITH batch AS MATERIALIZED (
    SELECT id, message_id
    FROM zulip.fts_update_log
    ORDER BY id
    LIMIT 1000
    FOR UPDATE SKIP LOCKED
), messages AS MATERIALIZED (
    SELECT id
    FROM zulip.zerver_message
    WHERE id IN (SELECT message_id FROM batch)
    ORDER BY id
    FOR NO KEY UPDATE
), indexed AS (
    UPDATE zulip.zerver_message AS message
    SET search_tsvector = pg_catalog.to_tsvector(
        'zulip.english_us_search', message.subject || message.rendered_content
    )
    FROM messages
    WHERE message.id = messages.id
    RETURNING message.id
), removed AS (
    DELETE FROM zulip.fts_update_log AS queued
    USING batch
    WHERE queued.id = batch.id
    RETURNING queued.id
)
SELECT (SELECT count(*) FROM removed) AS processed,
       (SELECT count(*) FROM indexed) AS indexed;
