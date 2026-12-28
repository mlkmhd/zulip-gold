-- Apply only to a disposable database at 0558.
BEGIN;
SET LOCAL search_path = pg_catalog, zulip;
DELETE FROM django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0554' AND '0558';
DELETE FROM auth_permission WHERE content_type_id IN (
    SELECT id FROM django_content_type WHERE (app_label, model) = ('zerver', 'imageattachment')
);
DELETE FROM django_content_type WHERE (app_label, model) = ('zerver', 'imageattachment');
DROP TABLE zerver_imageattachment;
ALTER TABLE zerver_onboardingstep ALTER COLUMN onboarding_step TYPE varchar(30);
ALTER TABLE zerver_realmuserdefault DROP COLUMN web_animate_image_previews;
ALTER TABLE zerver_userprofile DROP COLUMN web_animate_image_previews;
UPDATE zerver_realmuserdefault SET dense_mode = true, web_font_size_px = 14, web_line_height_percent = 125;
UPDATE zerver_userprofile SET dense_mode = true, web_font_size_px = 14, web_line_height_percent = 125;
COMMIT;
