-- Apply only to a disposable database at 0622 to rerun the backfill.
BEGIN;
SET LOCAL search_path = pg_catalog, zulip;
DELETE FROM django_migrations WHERE app = 'zerver' AND name = '0622_backfill_imageattachment_again';

WITH owner AS (
    SELECT id, realm_id FROM zerver_userprofile WHERE role = 100 AND is_active AND NOT is_bot ORDER BY id LIMIT 1
)
INSERT INTO zerver_attachment (file_name, path_id, create_time, size, owner_id, realm_id)
SELECT file_name, 'legacy-image-fixture/' || file_name, now(), 100, owner.id, owner.realm_id
FROM owner CROSS JOIN (VALUES ('animated.gif'), ('missing.png'), ('invalid.jpg'), ('uppercase.GIF'), ('existing.gif')) AS files(file_name);

INSERT INTO zerver_imageattachment (realm_id, path_id, original_width_px, original_height_px, frames, thumbnail_metadata)
SELECT realm_id, path_id, 11, 12, 1, '[]'::jsonb FROM zerver_attachment WHERE path_id = 'legacy-image-fixture/existing.gif';
COMMIT;
