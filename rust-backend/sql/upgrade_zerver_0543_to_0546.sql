LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

DO $upgrade$
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND (name = '0001_squashed_0569'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0546' AND '0575'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0577' AND '0621'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0623' AND '0638'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0640' AND '0822')
    ) THEN
        RETURN;
    END IF;

    IF NOT EXISTS (SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0544_copy_avatar_images') THEN
        RAISE EXCEPTION 'Missing prerequisite zerver migration 0544_copy_avatar_images';
    END IF;

    IF NOT EXISTS (SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0545_attachment_content_type') THEN
        ALTER TABLE zulip.zerver_attachment ADD COLUMN content_type text;
        ALTER TABLE zulip.zerver_archivedattachment ADD COLUMN content_type text;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0545_attachment_content_type', clock_timestamp());
    END IF;

    -- Keep the physical zerver_huddle table while adopting the new model name.
    UPDATE zulip.django_content_type AS old SET model = 'directmessagegroup'
    WHERE old.app_label = 'zerver' AND old.model = 'huddle'
        AND NOT EXISTS (SELECT FROM zulip.django_content_type WHERE (app_label, model) = ('zerver', 'directmessagegroup'));
    INSERT INTO zulip.django_content_type (app_label, model)
    VALUES ('zerver', 'directmessagegroup') ON CONFLICT DO NOTHING;
    UPDATE zulip.auth_permission AS permission
    SET name = 'Can ' || action.name || ' direct message group', codename = action.name || '_directmessagegroup'
    FROM zulip.django_content_type AS model, unnest(ARRAY['add','change','delete','view']) AS action(name)
    WHERE (model.app_label, model.model) = ('zerver', 'directmessagegroup') AND permission.content_type_id = model.id
        AND permission.codename = action.name || '_huddle'
        AND NOT EXISTS (SELECT FROM zulip.auth_permission AS new
            WHERE new.content_type_id = model.id AND new.codename = action.name || '_directmessagegroup');
    INSERT INTO zulip.auth_permission (name, content_type_id, codename)
    SELECT 'Can ' || action.name || ' direct message group', model.id, action.name || '_directmessagegroup'
    FROM zulip.django_content_type AS model, unnest(ARRAY['add','change','delete','view']) AS action(name)
    WHERE (model.app_label, model.model) = ('zerver', 'directmessagegroup') ON CONFLICT DO NOTHING;
    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0546_rename_huddle_directmessagegroup_and_more', clock_timestamp());
END
$upgrade$;
