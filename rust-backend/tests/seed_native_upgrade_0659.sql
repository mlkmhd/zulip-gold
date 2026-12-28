-- Apply only to a disposable database at 0663.
BEGIN;
SET LOCAL search_path = pg_catalog, zulip;

DELETE FROM django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0660' AND '0663';
ALTER TABLE zerver_imageattachment DROP COLUMN content_type;
ALTER TABLE zerver_archivetransaction DROP COLUMN protect_from_deletion;
ALTER TABLE zerver_realm DROP COLUMN enable_guest_user_dm_warning;

WITH uploaded AS (
    INSERT INTO zerver_attachment (file_name, path_id, create_time, size, content_type, owner_id, realm_id)
    SELECT 'legacy-image.png', 'phase6-0659/legacy-image.png', clock_timestamp(), 20, 'image/png', profile.id, realm.id
    FROM zerver_realm AS realm JOIN zerver_userprofile AS profile ON profile.realm_id = realm.id
    WHERE realm.string_id = '' AND profile.is_active AND profile.role = 100
    ORDER BY profile.id LIMIT 1 RETURNING path_id, realm_id
)
INSERT INTO zerver_imageattachment (path_id, original_width_px, original_height_px, frames, thumbnail_metadata, realm_id)
SELECT path_id, 2, 2, 1, '{}', realm_id FROM uploaded;

WITH active_channels AS MATERIALIZED (
    SELECT stream.id, stream.realm_id FROM zerver_stream AS stream JOIN zerver_realm AS realm ON realm.id = stream.realm_id
    WHERE realm.string_id = '' AND NOT stream.deactivated ORDER BY stream.id LIMIT 2
), disabled AS (
    UPDATE zerver_stream SET deactivated = true WHERE id = (SELECT min(id) FROM active_channels)
    RETURNING id, realm_id
)
UPDATE zerver_realm AS realm SET moderation_request_channel_id = disabled.id,
    new_stream_announcements_stream_id = disabled.id, zulip_update_announcements_stream_id = disabled.id,
    signup_announcements_stream_id = (SELECT max(id) FROM active_channels)
FROM disabled WHERE disabled.realm_id = realm.id;

COMMIT;
