-- Apply only to a disposable database at 0728.
BEGIN;
SET LOCAL search_path = pg_catalog, zulip;

ALTER TABLE zerver_stream
    DROP COLUMN can_move_messages_within_channel_group_id,
    DROP COLUMN can_move_messages_out_of_channel_group_id,
    DROP COLUMN can_resolve_topics_group_id;
ALTER TABLE zerver_userprofile DROP COLUMN web_left_sidebar_unreads_count_summary;
ALTER TABLE zerver_realmuserdefault DROP COLUMN web_left_sidebar_unreads_count_summary;

DELETE FROM django_migrations WHERE app = 'zerver'
AND substring(name FROM '^[0-9]{4}') BETWEEN '0719' AND '0728';
COMMIT;
