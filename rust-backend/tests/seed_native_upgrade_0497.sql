DELETE FROM zulip.django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0498' AND '0500';
-- These migrations were on an independent branch and could already be recorded.
INSERT INTO zulip.django_migrations (app, name, applied)
VALUES ('zerver', '0501_delete_dangling_usermessages', clock_timestamp()),
       ('zerver', '0517_resort_edit_history', clock_timestamp());
ALTER TABLE zulip.zerver_realm DROP COLUMN zulip_update_announcements_stream_id;
ALTER TABLE zulip.zerver_realm RENAME COLUMN new_stream_announcements_stream_id TO notifications_stream_id;
ALTER TABLE zulip.zerver_realm RENAME COLUMN signup_announcements_stream_id TO signup_notifications_stream_id;
ALTER TABLE zulip.zerver_realm
    RENAME CONSTRAINT zerver_realm_new_stream_announcem_dc0a0303_fk_zerver_st TO legacy_notifications_stream_fk;
ALTER TABLE zulip.zerver_realm
    RENAME CONSTRAINT zerver_realm_signup_announcements_9bdc4b8b_fk_zerver_st TO legacy_signup_notifications_stream_fk;
ALTER INDEX zulip.zerver_realm_new_stream_announcements_stream_id_dc0a0303 RENAME TO zerver_realm_notifications_stream_id_f07609e9;
ALTER INDEX zulip.zerver_realm_signup_announcements_stream_id_9bdc4b8b RENAME TO zerver_realm_signup_notifications_stream_id_1e735af4;
UPDATE zulip.zerver_realm AS realm SET
    notifications_stream_id = (SELECT id FROM zulip.zerver_stream WHERE realm_id = realm.id AND name = 'general'),
    signup_notifications_stream_id = (
        SELECT id FROM zulip.zerver_stream WHERE realm_id = realm.id AND name <> 'general' AND NOT deactivated ORDER BY id LIMIT 1
    )
WHERE realm.string_id = '';
