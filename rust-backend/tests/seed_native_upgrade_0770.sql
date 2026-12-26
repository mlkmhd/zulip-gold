-- Apply only to a disposable database at 0772.
BEGIN;
SET LOCAL search_path = pg_catalog, zulip;

ALTER TABLE zerver_realmemoji ALTER COLUMN author_id DROP NOT NULL;

DO $seed$
DECLARE
    owner zerver_userprofile;
    inactive_owner zerver_userprofile;
BEGIN
    SELECT * INTO STRICT owner FROM zerver_userprofile
    WHERE role = 100 AND is_active AND NOT is_bot ORDER BY id LIMIT 1;
    UPDATE zerver_userprofile SET role = 100
    WHERE delivery_email = 'peer-0792@example.test' AND NOT is_active
    RETURNING * INTO STRICT inactive_owner;

    INSERT INTO zerver_realmemoji (name, file_name, is_animated, deactivated, author_id, realm_id)
    VALUES ('active-owner-0771', NULL, false, false, NULL, owner.realm_id),
           ('inactive-owner-0771', NULL, false, false, NULL, inactive_owner.realm_id),
           ('existing-owner-0771', NULL, false, false, inactive_owner.id, inactive_owner.realm_id);

    INSERT INTO zerver_attachment (file_name, path_id, create_time, size, owner_id, realm_id)
    VALUES ('live-image.png', 'phase6-0772/live-image.png', now(), 12, owner.id, owner.realm_id);
    INSERT INTO zerver_archivedattachment (file_name, path_id, create_time, size, owner_id, realm_id)
    VALUES ('archived-image.png', 'phase6-0772/archived-image.png', now(), 12, owner.id, owner.realm_id);
    INSERT INTO zerver_imageattachment (path_id, original_width_px, original_height_px,
                                       frames, thumbnail_metadata, realm_id)
    SELECT 'phase6-0772/' || image, 2, 2, 1, '{}', owner.realm_id
    FROM unnest(ARRAY['live-image.png', 'archived-image.png', 'orphan-image.png']) AS files(image);

    DELETE FROM django_migrations WHERE app = 'zerver'
    AND name IN ('0771_alter_realmemoji_author', '0772_clean_up_imageattachments');
END
$seed$;
COMMIT;
