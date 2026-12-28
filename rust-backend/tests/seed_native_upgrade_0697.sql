-- Apply only to a disposable database at 0701.
BEGIN;
SET LOCAL search_path = pg_catalog, zulip;

ALTER TABLE zerver_scheduledmessage DROP COLUMN reminder_target_message_id, DROP COLUMN request_timestamp;
DELETE FROM django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0698' AND '0701';

WITH legacy_owner AS (
    SELECT profile.id AS owner_id, realm.id AS realm_id
    FROM zerver_realm AS realm JOIN zerver_userprofile AS profile ON profile.realm_id = realm.id
    WHERE realm.string_id = '' AND profile.role = 100 AND profile.is_active AND NOT profile.is_bot
    ORDER BY profile.id LIMIT 1
), stale_membership AS (
    UPDATE zerver_usergroupmembership AS membership SET user_group_id = member_group.usergroup_ptr_id
    FROM legacy_owner AS owner
    JOIN zerver_namedusergroup AS owner_group ON owner_group.realm_id = owner.realm_id
        AND owner_group.is_system_group AND owner_group.name = 'role:owners'
    JOIN zerver_namedusergroup AS member_group ON member_group.realm_id = owner.realm_id
        AND member_group.is_system_group AND member_group.name = 'role:members'
    WHERE membership.user_profile_id = owner.owner_id AND membership.user_group_id = owner_group.usergroup_ptr_id
    RETURNING owner.owner_id, owner.realm_id
)
INSERT INTO zerver_usergroupmembership (user_profile_id, user_group_id)
SELECT changed.owner_id, full_members.usergroup_ptr_id
FROM stale_membership AS changed JOIN zerver_namedusergroup AS full_members USING (realm_id)
WHERE full_members.is_system_group AND full_members.name = 'role:fullmembers'
ON CONFLICT DO NOTHING;

COMMIT;
