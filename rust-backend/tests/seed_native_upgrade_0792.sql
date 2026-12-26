-- Apply only to a disposable database at 0797 before testing data upgrades.
BEGIN;
SET LOCAL search_path = pg_catalog, zulip;
ALTER TABLE zerver_userprofile DROP COLUMN is_deleted;
ALTER TABLE zerver_huddle DROP CONSTRAINT zerver_huddle_recipient_id_e3e1fadc_uniq;
ALTER TABLE zerver_stream DROP CONSTRAINT zerver_stream_recipient_id_85263e1b_uniq;
CREATE INDEX fixture_0792_huddle_hash ON zerver_huddle (huddle_hash);
CREATE INDEX fixture_0792_huddle_recipient ON zerver_huddle (recipient_id);
CREATE INDEX fixture_0792_stream_recipient ON zerver_stream (recipient_id);
CREATE INDEX fixture_0792_huddle_composite ON zerver_huddle (huddle_hash, group_size);
-- Simulate a Django run that created the index but did not attach it.
CREATE UNIQUE INDEX zerver_stream_recipient_id_85263e1b_uniq ON zerver_stream (recipient_id);

DO $seed$
DECLARE
    owner zerver_userprofile;
    foreign_realm integer;
    foreign_creator integer;
BEGIN
    SELECT * INTO STRICT owner FROM zerver_userprofile
    WHERE role = 100 AND is_active AND NOT is_bot ORDER BY id LIMIT 1;
    INSERT INTO zerver_realm
    SELECT payload.* FROM zerver_realm AS realm
    CROSS JOIN LATERAL jsonb_populate_record(NULL::zerver_realm, to_jsonb(realm) ||
        jsonb_build_object('id', nextval('zerver_realm_id_seq'), 'uuid', gen_random_uuid(),
                           'string_id', 'upgrade-0792-peer', 'name', 'Upgrade fixture organization')) AS payload
    WHERE realm.id = owner.realm_id
    RETURNING id INTO foreign_realm;
    INSERT INTO zerver_userprofile
    SELECT * FROM jsonb_populate_record(NULL::zerver_userprofile, to_jsonb(owner) ||
        jsonb_build_object('id', nextval('zerver_userprofile_id_seq'), 'uuid', gen_random_uuid(),
            'email', 'peer-0792@example.test', 'delivery_email', 'peer-0792@example.test',
            'api_key', md5('native migration 0792 fixture peer'), 'full_name', 'Upgrade fixture creator',
            'realm_id', foreign_realm, 'role', 400, 'is_active', false, 'recipient_id', NULL))
    RETURNING id INTO foreign_creator;

    INSERT INTO zerver_customprofilefield
        (realm_id, name, field_type, field_data, hint, "order", display_in_profile_summary, required)
    VALUES (owner.realm_id, 'Twitter', 7, '{"subtype":"twitter"}', 'upgrade 0792', 901, false, false),
           (foreign_realm, 'Twitter', 7, '{"subtype": "twitter"}', 'upgrade 0792 custom', 902, false, false),
           (owner.realm_id, 'Fixture account', 7, '{"subtype":"twitter"}', 'upgrade 0792 custom', 903, false, false);

    WITH foreign_group AS (
        INSERT INTO zerver_usergroup (realm_id) VALUES (owner.realm_id) RETURNING id
    ), local_group AS (
        INSERT INTO zerver_usergroup (realm_id) VALUES (owner.realm_id) RETURNING id
    )
    INSERT INTO zerver_namedusergroup
        (usergroup_ptr_id, name, description, is_system_group, realm_id, creator_id,
         can_mention_group_id, can_manage_group_id, can_join_group_id, can_add_members_group_id,
         can_leave_group_id, can_remove_members_group_id)
    SELECT id, 'upgrade-0792 foreign creator', '', false, owner.realm_id, foreign_creator, id, id, id, id, id, id
    FROM foreign_group
    UNION ALL
    SELECT id, 'upgrade-0792 local creator', '', false, owner.realm_id, owner.id, id, id, id, id, id, id
    FROM local_group;

    DELETE FROM django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0793' AND '0797';
END
$seed$;
COMMIT;
