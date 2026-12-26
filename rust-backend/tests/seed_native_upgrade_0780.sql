-- Apply only to a disposable database at 0788 before testing data upgrades.
BEGIN;
SET LOCAL search_path = pg_catalog, zulip;
ALTER TABLE zerver_realm DROP COLUMN workplace_users_group_id, DROP COLUMN media_preview_size;
ALTER TABLE zerver_realmfilter
    DROP COLUMN alternative_url_templates, DROP COLUMN reverse_template, DROP COLUMN example_input;

DO $seed$
DECLARE
    organization integer;
    owner zerver_userprofile;
    everyone bigint;
BEGIN
    FOR organization IN SELECT id FROM zerver_realm ORDER BY id LOOP
        IF NOT EXISTS (
            SELECT FROM zerver_namedusergroup WHERE realm_id = organization
            AND name = 'role:everyone' AND is_system_group
        ) THEN
            INSERT INTO zerver_usergroup (realm_id) VALUES (organization) RETURNING id INTO everyone;
            INSERT INTO zerver_namedusergroup
                (usergroup_ptr_id, name, description, is_system_group, realm_id,
                 can_mention_group_id, can_manage_group_id, can_join_group_id, can_add_members_group_id,
                 can_leave_group_id, can_remove_members_group_id)
            VALUES (everyone, 'role:everyone', '', true, organization,
                    everyone, everyone, everyone, everyone, everyone, everyone);
        END IF;
    END LOOP;

    SELECT * INTO STRICT owner FROM zerver_userprofile
    WHERE role = 100 AND is_active AND NOT is_bot ORDER BY id LIMIT 1;
    SELECT usergroup_ptr_id INTO STRICT everyone FROM zerver_namedusergroup
    WHERE realm_id = owner.realm_id AND name = 'role:everyone' AND is_system_group;

    INSERT INTO zerver_usergroup (id, realm_id) VALUES (708001, owner.realm_id), (708002, owner.realm_id);
    INSERT INTO zerver_usergroupmembership (user_group_id, user_profile_id)
    VALUES (708001, owner.id), (708002, owner.id);
    INSERT INTO zerver_groupgroupmembership (supergroup_id, subgroup_id)
    VALUES (708002, everyone);
    UPDATE zerver_realm SET can_create_groups_id = 708001 WHERE id = owner.realm_id;

    INSERT INTO zerver_realmfilter (pattern, url_template, "order", realm_id)
    VALUES ('legacy-(?P<id>[0-9]+)', 'https://example.test/legacy/{id}', 780, owner.realm_id);

    DELETE FROM django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0781' AND '0788';
END
$seed$;
COMMIT;
