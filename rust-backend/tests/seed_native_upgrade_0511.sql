DELETE FROM zulip.django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0512' AND '0515';

ALTER TABLE zulip.zerver_usergroup
    ADD COLUMN name varchar(100), ADD COLUMN description text,
    ADD COLUMN is_system_group boolean, ADD COLUMN can_mention_group_id integer;
UPDATE zulip.zerver_usergroup AS base SET
    name = coalesce(named.name, 'legacy-unnamed-' || base.id),
    description = coalesce(named.description, ''),
    is_system_group = coalesce(named.is_system_group, false),
    can_mention_group_id = coalesce(named.can_mention_group_id, base.id)
FROM zulip.zerver_usergroup AS original
LEFT JOIN zulip.zerver_namedusergroup AS named ON named.usergroup_ptr_id = original.id
WHERE original.id = base.id;
ALTER TABLE zulip.zerver_usergroup
    ALTER COLUMN name SET NOT NULL, ALTER COLUMN description SET NOT NULL,
    ALTER COLUMN is_system_group SET NOT NULL, ALTER COLUMN can_mention_group_id SET NOT NULL,
    ADD UNIQUE (realm_id, name),
    ADD FOREIGN KEY (can_mention_group_id) REFERENCES zulip.zerver_usergroup(id) DEFERRABLE INITIALLY DEFERRED;

ALTER TABLE zulip.zerver_realmauditlog
    DROP CONSTRAINT zerver_realmauditlog_modified_user_group__56329312_fk_zerver_na,
    ALTER COLUMN modified_user_group_id TYPE integer,
    ADD FOREIGN KEY (modified_user_group_id) REFERENCES zulip.zerver_usergroup(id) DEFERRABLE INITIALLY DEFERRED;
ALTER TABLE zulip.zerver_scheduledmessagenotificationemail
    DROP CONSTRAINT zerver_scheduledmess_mentioned_user_group_6c2b438d_fk_zerver_na,
    ALTER COLUMN mentioned_user_group_id TYPE integer,
    ADD FOREIGN KEY (mentioned_user_group_id) REFERENCES zulip.zerver_usergroup(id) DEFERRABLE INITIALLY DEFERRED;
ALTER TABLE zulip.zerver_groupgroupmembership
    DROP CONSTRAINT zerver_groupgroupmem_subgroup_id_3ec521bb_fk_zerver_na,
    ALTER COLUMN subgroup_id TYPE integer,
    ADD FOREIGN KEY (subgroup_id) REFERENCES zulip.zerver_usergroup(id) DEFERRABLE INITIALLY DEFERRED;
DROP TABLE zulip.zerver_namedusergroup;

WITH fixture AS (
    SELECT nextval('zulip.zerver_usergroup_id_seq') AS id, id AS realm_id
    FROM zulip.zerver_realm WHERE string_id = ''
)
INSERT INTO zulip.zerver_usergroup (id, realm_id, name, description, is_system_group, can_mention_group_id)
SELECT id, realm_id, 'Legacy dispatch', 'Imported group description', false, id FROM fixture
RETURNING id AS legacy_group_id \gset

INSERT INTO zulip.zerver_groupgroupmembership (supergroup_id, subgroup_id)
SELECT parent.id, :legacy_group_id FROM zulip.zerver_usergroup AS parent
JOIN zulip.zerver_realm AS realm ON realm.id = parent.realm_id
WHERE realm.string_id = '' AND parent.name = 'role:members';
