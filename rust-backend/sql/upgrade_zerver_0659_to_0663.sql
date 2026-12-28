LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

DO $upgrade$
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND substring(name FROM '^[0-9]{4}') BETWEEN '0663' AND '0822'
    ) THEN
        RETURN;
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0659_remove_realm_bot_creation_policy'
    ) THEN
        RAISE EXCEPTION 'Missing prerequisite zerver migration 0659_remove_realm_bot_creation_policy';
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0660_add_imageattachment_content_type'
    ) THEN
        ALTER TABLE zulip.zerver_imageattachment ADD COLUMN IF NOT EXISTS content_type text;
        UPDATE zulip.zerver_imageattachment AS image SET content_type = attachment.content_type
        FROM zulip.zerver_attachment AS attachment
        WHERE attachment.path_id = image.path_id AND image.content_type IS NULL AND attachment.content_type IS NOT NULL;
        SET CONSTRAINTS ALL IMMEDIATE;
        SET CONSTRAINTS ALL DEFERRED;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0660_add_imageattachment_content_type', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0661_archivetransaction_protect_from_deletion'
    ) THEN
        ALTER TABLE zulip.zerver_archivetransaction ADD COLUMN protect_from_deletion boolean DEFAULT false NOT NULL;
        ALTER TABLE zulip.zerver_archivetransaction ALTER COLUMN protect_from_deletion DROP DEFAULT;
        CREATE INDEX zerver_archivetransaction_protect_from_deletion_a67491c1
            ON zulip.zerver_archivetransaction (protect_from_deletion);
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0661_archivetransaction_protect_from_deletion', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0662_clear_realm_channel_fields_if_configured_channel_deactivated'
    ) THEN
        WITH deactivated AS (SELECT id FROM zulip.zerver_stream WHERE deactivated)
        UPDATE zulip.zerver_realm AS realm SET
            moderation_request_channel_id = CASE WHEN realm.moderation_request_channel_id IN (SELECT id FROM deactivated)
                THEN NULL ELSE realm.moderation_request_channel_id END,
            new_stream_announcements_stream_id = CASE WHEN realm.new_stream_announcements_stream_id IN (SELECT id FROM deactivated)
                THEN NULL ELSE realm.new_stream_announcements_stream_id END,
            signup_announcements_stream_id = CASE WHEN realm.signup_announcements_stream_id IN (SELECT id FROM deactivated)
                THEN NULL ELSE realm.signup_announcements_stream_id END,
            zulip_update_announcements_stream_id = CASE WHEN realm.zulip_update_announcements_stream_id IN (SELECT id FROM deactivated)
                THEN NULL ELSE realm.zulip_update_announcements_stream_id END
        WHERE EXISTS (SELECT FROM deactivated WHERE id IN (realm.moderation_request_channel_id,
            realm.new_stream_announcements_stream_id, realm.signup_announcements_stream_id,
            realm.zulip_update_announcements_stream_id));
        SET CONSTRAINTS ALL IMMEDIATE;
        SET CONSTRAINTS ALL DEFERRED;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0662_clear_realm_channel_fields_if_configured_channel_deactivated', clock_timestamp());
    END IF;

    ALTER TABLE zulip.zerver_realm ADD COLUMN enable_guest_user_dm_warning boolean DEFAULT true NOT NULL;
    ALTER TABLE zulip.zerver_realm ALTER COLUMN enable_guest_user_dm_warning DROP DEFAULT;
    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0663_realm_enable_guest_user_dm_warning', clock_timestamp());
END
$upgrade$;
