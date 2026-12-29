DELETE FROM zulip.django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0505' AND '0508';
ALTER TABLE zulip.zerver_realm
    DROP COLUMN require_unique_names, DROP COLUMN custom_upload_quota_gb, ADD COLUMN upload_quota_gb integer;
UPDATE zulip.zerver_realm SET upload_quota_gb = 128 WHERE string_id = '';
ALTER TABLE zulip.zerver_realmuserdefault
    DROP COLUMN web_font_size_px, DROP COLUMN web_line_height_percent, DROP COLUMN receives_typing_notifications;
ALTER TABLE zulip.zerver_userprofile
    DROP COLUMN web_font_size_px, DROP COLUMN web_line_height_percent, DROP COLUMN receives_typing_notifications;
