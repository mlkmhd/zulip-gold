LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

DO $upgrade$
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0622_backfill_imageattachment_again'
    ) THEN
        RETURN;
    END IF;

    INSERT INTO zulip.zerver_imageattachment (realm_id, path_id, original_width_px, original_height_px, frames, thumbnail_metadata)
    SELECT attachment.realm_id, attachment.path_id, (metadata->>'width')::int, (metadata->>'height')::int,
        (metadata->>'frames')::int, '[]'::jsonb
    FROM pg_temp.zulip_backfill_attachment_images AS images
    JOIN zulip.zerver_attachment AS attachment ON attachment.id = images.id AND attachment.path_id = images.metadata->>'path'
    ON CONFLICT (path_id) DO NOTHING;
    SET CONSTRAINTS ALL IMMEDIATE;
    SET CONSTRAINTS ALL DEFERRED;

    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0622_backfill_imageattachment_again', clock_timestamp());
END
$upgrade$;
