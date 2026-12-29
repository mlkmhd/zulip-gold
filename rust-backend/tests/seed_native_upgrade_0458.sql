DELETE FROM zulip.django_migrations WHERE app='zerver'
    AND name='0459_remove_invalid_characters_from_user_group_name';
UPDATE zulip.zerver_usergroup SET name = '@' || name WHERE is_system_group AND starts_with(name, 'role:');

WITH fixture AS (
    SELECT nextval('zulip.zerver_usergroup_id_seq') AS id, realm.id AS realm_id, old_name, marker
    FROM zulip.zerver_realm AS realm CROSS JOIN (VALUES
        ('@channel:Incident review', 'prefix removal'),
        ('user:Incident review', 'rename collision'),
        ('stream:Legacy dispatch', 'existing collision'),
        ('group:', 'empty name')
    ) AS records(old_name, marker) WHERE realm.string_id = ''
)
INSERT INTO zulip.zerver_usergroup (id, realm_id, name, description, is_system_group, can_mention_group_id)
SELECT id, realm_id, old_name, marker, false, id FROM fixture;
