-- Apply only to a disposable database at 0689.
BEGIN;
SET LOCAL search_path = pg_catalog, zulip;

DELETE FROM django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0685' AND '0689';
ALTER TABLE zerver_realmuserdefault ADD COLUMN dense_mode boolean NOT NULL DEFAULT false;
ALTER TABLE zerver_userprofile ADD COLUMN dense_mode boolean NOT NULL DEFAULT true;
ALTER TABLE zerver_realm DROP COLUMN can_resolve_topics_group_id;
DELETE FROM zerver_onboardingstep WHERE onboarding_step = 'navigation_tour_video';

WITH anonymous AS (
    INSERT INTO zerver_usergroup (realm_id) SELECT id FROM zerver_realm WHERE string_id = '' RETURNING id, realm_id
), members AS (
    INSERT INTO zerver_usergroupmembership (user_group_id, user_profile_id)
    SELECT anonymous.id, (SELECT profile.id FROM zerver_userprofile AS profile WHERE profile.realm_id = anonymous.realm_id
        AND profile.role = 100 ORDER BY profile.id LIMIT 1) FROM anonymous
), subgroups AS (
    INSERT INTO zerver_groupgroupmembership (supergroup_id, subgroup_id)
    SELECT anonymous.id, named.usergroup_ptr_id FROM anonymous
    JOIN zerver_namedusergroup AS named ON named.realm_id = anonymous.realm_id
    WHERE named.is_system_group AND named.name = 'role:members'
)
UPDATE zerver_realm AS realm SET can_move_messages_between_topics_group_id = anonymous.id
FROM anonymous WHERE realm.id = anonymous.realm_id;

COMMIT;
