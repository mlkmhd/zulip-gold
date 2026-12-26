LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

DO $upgrade$
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND substring(name FROM '^[0-9]{4}') BETWEEN '0772' AND '0822'
    ) THEN
        RETURN;
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0771_alter_realmemoji_author'
    ) THEN
        IF NOT EXISTS (
            SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0770_recreate_missing_realmemoji'
        ) THEN
            RAISE EXCEPTION 'Missing prerequisite zerver migration 0770_recreate_missing_realmemoji';
        END IF;

        UPDATE zulip.zerver_realmemoji AS emoji
        SET author_id = (
            SELECT owner.id FROM zulip.zerver_userprofile AS owner
            WHERE owner.realm_id = emoji.realm_id AND owner.role = 100
            ORDER BY owner.is_active DESC, owner.id
            LIMIT 1
        )
        WHERE emoji.author_id IS NULL;
        SET CONSTRAINTS ALL IMMEDIATE;
        SET CONSTRAINTS ALL DEFERRED;
        ALTER TABLE zulip.zerver_realmemoji ALTER COLUMN author_id SET NOT NULL;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0771_alter_realmemoji_author', clock_timestamp());
    END IF;

    DELETE FROM zulip.zerver_imageattachment AS image
    WHERE NOT EXISTS (SELECT FROM zulip.zerver_attachment WHERE path_id = image.path_id)
      AND NOT EXISTS (SELECT FROM zulip.zerver_archivedattachment WHERE path_id = image.path_id);
    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0772_clean_up_imageattachments', clock_timestamp());
END
$upgrade$;
