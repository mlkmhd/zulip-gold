LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

\set upgrade_system_bot_realm 'zulipinternal'
\getenv upgrade_system_bot_realm ZULIP_SYSTEM_BOT_REALM
SET LOCAL zulip.upgrade_system_bot_realm = :'upgrade_system_bot_realm';

DO $upgrade$
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND substring(name FROM '^[0-9]{4}') BETWEEN '0701' AND '0822'
    ) THEN
        RETURN;
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0697_empty_topic_name_for_dms_from_third_party_imports'
    ) THEN
        RAISE EXCEPTION 'Missing prerequisite zerver migration 0697_empty_topic_name_for_dms_from_third_party_imports';
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0698_scheduledmessage_request_timestamp'
    ) THEN
        ALTER TABLE zulip.zerver_scheduledmessage
            ADD COLUMN request_timestamp timestamptz NOT NULL DEFAULT statement_timestamp();
        ALTER TABLE zulip.zerver_scheduledmessage ALTER COLUMN request_timestamp DROP DEFAULT;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0698_scheduledmessage_request_timestamp', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0699_scheduledmessage_reminder_target_message_id'
    ) THEN
        ALTER TABLE zulip.zerver_scheduledmessage ADD COLUMN reminder_target_message_id integer;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0699_scheduledmessage_reminder_target_message_id', clock_timestamp());
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0700_fix_user_role_system_groups'
    ) THEN
        WITH role_groups AS (
            SELECT group_row.usergroup_ptr_id AS id, group_row.realm_id, roles.role
            FROM zulip.zerver_namedusergroup AS group_row
            JOIN (VALUES ('role:owners', 100), ('role:administrators', 200),
                         ('role:moderators', 300), ('role:members', 400),
                         ('role:everyone', 600)) AS roles(name, role) USING (name)
            WHERE group_row.is_system_group
        ), direct_roles AS (
            SELECT membership.id, profile.id AS user_id, profile.realm_id, profile.role,
                   saved.role AS old_role, count(*) OVER (PARTITION BY profile.id) AS role_count
            FROM zulip.zerver_userprofile AS profile
            JOIN zulip.zerver_realm AS realm ON realm.id = profile.realm_id
            JOIN zulip.zerver_usergroupmembership AS membership ON membership.user_profile_id = profile.id
            JOIN role_groups AS saved ON saved.id = membership.user_group_id AND saved.realm_id = realm.id
            WHERE realm.string_id <> current_setting('zulip.upgrade_system_bot_realm')
        ), changed AS (
            UPDATE zulip.zerver_usergroupmembership AS membership SET user_group_id = expected.id
            FROM direct_roles AS direct
            JOIN role_groups AS expected ON expected.realm_id = direct.realm_id AND expected.role = direct.role
            WHERE membership.id = direct.id AND direct.role_count = 1 AND direct.role <> direct.old_role
            RETURNING direct.user_id, direct.realm_id, direct.role, direct.old_role
        ), full_groups AS (
            SELECT usergroup_ptr_id AS id, realm_id FROM zulip.zerver_namedusergroup
            WHERE is_system_group AND name = 'role:fullmembers'
        ), removed_full_members AS (
            DELETE FROM zulip.zerver_usergroupmembership AS membership
            USING changed, full_groups
            WHERE changed.role <> 400 AND full_groups.realm_id = changed.realm_id
              AND membership.user_profile_id = changed.user_id AND membership.user_group_id = full_groups.id
        ), added_full_members AS (
            INSERT INTO zulip.zerver_usergroupmembership (user_profile_id, user_group_id)
            SELECT changed.user_id, full_groups.id
            FROM changed JOIN full_groups USING (realm_id)
            JOIN zulip.zerver_realm AS realm ON realm.id = changed.realm_id
            WHERE changed.role = 400 AND realm.waiting_period_threshold = 0
            ON CONFLICT DO NOTHING
        ), role_counts AS (
            SELECT realm_id, jsonb_build_object(
                '11', jsonb_build_object(
                    '100', count(*) FILTER (WHERE NOT is_bot AND role = 100),
                    '200', count(*) FILTER (WHERE NOT is_bot AND role = 200),
                    '300', count(*) FILTER (WHERE NOT is_bot AND role = 300),
                    '400', count(*) FILTER (WHERE NOT is_bot AND role = 400),
                    '600', count(*) FILTER (WHERE NOT is_bot AND role = 600)),
                '12', count(*) FILTER (WHERE is_bot)) AS counts
            FROM zulip.zerver_userprofile
            WHERE is_active AND realm_id IN (SELECT realm_id FROM changed)
            GROUP BY realm_id
        )
        INSERT INTO zulip.zerver_realmauditlog (realm_id, modified_user_id, event_type, event_time, backfilled, extra_data)
        SELECT changed.realm_id, changed.user_id, 105, clock_timestamp(), true,
               jsonb_build_object('1', changed.old_role, '2', changed.role, '10', COALESCE(
                    role_counts.counts, '{"11":{"100":0,"200":0,"300":0,"400":0,"600":0},"12":0}'::jsonb))
        FROM changed LEFT JOIN role_counts USING (realm_id);

        -- Later migrations alter the audit table in this transaction.
        SET CONSTRAINTS ALL IMMEDIATE;
        SET CONSTRAINTS ALL DEFERRED;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0700_fix_user_role_system_groups', clock_timestamp());
    END IF;

    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0701_merge', clock_timestamp());
END
$upgrade$;
