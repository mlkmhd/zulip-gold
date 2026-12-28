-- Apply only to a disposable database at 0648.
BEGIN;
SET LOCAL search_path = pg_catalog, zulip;

DELETE FROM django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0641' AND '0648';
ALTER TABLE zerver_realmuserdefault DROP COLUMN web_suggest_update_timezone;
ALTER TABLE zerver_userprofile DROP COLUMN web_suggest_update_timezone;
ALTER TABLE zerver_realm DROP COLUMN moderation_request_channel_id, DROP COLUMN scheduled_deletion_date;
ALTER TABLE zerver_stream DROP COLUMN can_send_message_group_id,
    ADD COLUMN stream_post_policy smallint NOT NULL DEFAULT 1;
ALTER TABLE zerver_stream ALTER COLUMN stream_post_policy DROP DEFAULT;
DO $seed$
DECLARE
    template_channel zerver_stream;
    template_message zerver_message;
    policy smallint;
    channel_id integer;
    room_recipient integer;
BEGIN
    SELECT channel.* INTO STRICT template_channel
    FROM zerver_stream AS channel JOIN zerver_realm AS realm ON realm.id = channel.realm_id
    WHERE realm.string_id = '' AND channel.name = 'general';
    SELECT * INTO STRICT template_message FROM zerver_message WHERE content = 'Preserve channel topic';
    FOR policy IN 1..4 LOOP
        channel_id := nextval('zerver_stream_id_seq');
        INSERT INTO zerver_recipient (type, type_id) VALUES (2, channel_id) RETURNING id INTO room_recipient;
        INSERT INTO zerver_stream
        SELECT * FROM jsonb_populate_record(NULL::zerver_stream, to_jsonb(template_channel) ||
            jsonb_build_object('id', channel_id, 'name', 'phase6-0640-post-policy-' || policy,
                'recipient_id', room_recipient, 'stream_post_policy', policy,
                'is_recently_active', true, 'deactivated', false));
        IF policy IN (1, 2) THEN
            INSERT INTO zerver_message
            SELECT * FROM jsonb_populate_record(NULL::zerver_message, to_jsonb(template_message) ||
                jsonb_build_object('id', nextval('zerver_message_id_seq'), 'recipient_id', room_recipient,
                    'date_sent', clock_timestamp() - make_interval(days => CASE WHEN policy = 1 THEN 1 ELSE 181 END),
                    'content', 'phase6-0640-channel-' || policy));
        END IF;
    END LOOP;
END
$seed$;
COMMIT;
