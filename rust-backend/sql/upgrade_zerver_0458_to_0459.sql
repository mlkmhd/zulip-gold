LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

DO $upgrade$
DECLARE
    prefixes constant text[] := ARRAY['@', 'role:', 'user:', 'stream:', 'channel:', 'group:'];
    prefix_pattern constant text := '^(@|role:|user:|stream:|channel:|group:)';
    candidate record;
    replacement text;
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name <> '0517_resort_edit_history'
        AND (name IN ('0001_squashed_0569', '0501_mark_introduce_zulip_view_modals_as_read')
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0459' AND '0500'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0502' AND '0575'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0577' AND '0621'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0623' AND '0638'
             OR substring(name FROM '^[0-9]{4}') BETWEEN '0640' AND '0822')
    ) THEN
        RETURN;
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0458_realmauditlog_modified_user_group'
    ) THEN
        RAISE EXCEPTION 'Missing prerequisite zerver migration 0458_realmauditlog_modified_user_group';
    END IF;

    CREATE TEMP TABLE renamed_legacy_groups (
        id integer PRIMARY KEY, realm_id integer NOT NULL, name text NOT NULL
    ) ON COMMIT DROP;
    CREATE INDEX ON renamed_legacy_groups (realm_id, name);

    FOR candidate IN
        SELECT id, realm_id, name FROM zulip.zerver_usergroup
        WHERE NOT is_system_group AND name ~ prefix_pattern
        ORDER BY realm_id, array_position(prefixes, substring(name FROM prefix_pattern)), id
    LOOP
        replacement := regexp_replace(candidate.name, prefix_pattern || '+', '');
        IF replacement = '' OR EXISTS (
            SELECT FROM zulip.zerver_usergroup WHERE realm_id = candidate.realm_id
                AND name = replacement AND NOT is_system_group
        ) OR EXISTS (
            SELECT FROM pg_temp.renamed_legacy_groups WHERE realm_id = candidate.realm_id AND name = replacement
        ) THEN
            replacement := 'group:' || candidate.id;
        END IF;
        INSERT INTO pg_temp.renamed_legacy_groups VALUES (candidate.id, candidate.realm_id, replacement);
    END LOOP;

    INSERT INTO pg_temp.renamed_legacy_groups
        SELECT id, realm_id, substr(name, 2) FROM zulip.zerver_usergroup
        WHERE is_system_group AND starts_with(name, '@');
    UPDATE zulip.zerver_usergroup AS legacy SET name = renamed.name
    FROM pg_temp.renamed_legacy_groups AS renamed WHERE legacy.id = renamed.id;

    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0459_remove_invalid_characters_from_user_group_name', clock_timestamp());
END
$upgrade$;
