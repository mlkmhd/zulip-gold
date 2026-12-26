-- Apply only to a disposable database at 0756.
BEGIN;
SET LOCAL search_path = pg_catalog, zulip;

ALTER TABLE zerver_externalauthid DROP CONSTRAINT zerver_user_externalauth_uniq;
ALTER TABLE zerver_stream ADD COLUMN is_in_zephyr_realm boolean DEFAULT false NOT NULL;
ALTER TABLE zerver_stream ALTER COLUMN is_in_zephyr_realm DROP DEFAULT;
DROP INDEX zerver_usermessage_message_active_mobile_push_notification_idx;

WITH target AS (
    SELECT r.id AS realm_id, g.usergroup_ptr_id AS everyone
    FROM zerver_realm r
    JOIN zerver_namedusergroup g ON g.realm_id = r.id AND g.name = 'role:everyone'
    WHERE EXISTS (SELECT FROM zerver_userprofile u WHERE u.realm_id = r.id AND NOT u.is_bot)
    ORDER BY r.id LIMIT 1
), channels AS (
    INSERT INTO zerver_stream
        (name, date_created, deactivated, description, rendered_description, invite_only,
         history_public_to_subscribers, is_web_public, topics_policy, realm_id, is_in_zephyr_realm,
         can_add_subscribers_group_id, can_administer_channel_group_id,
         can_delete_any_message_group_id, can_delete_own_message_group_id,
         can_move_messages_out_of_channel_group_id, can_move_messages_within_channel_group_id,
         can_remove_subscribers_group_id, can_resolve_topics_group_id,
         can_send_message_group_id, can_subscribe_group_id)
    SELECT name, now(), false, '', '', false, true, false, 0, realm_id, false,
        everyone, everyone, everyone, everyone, everyone, everyone, everyone, everyone, everyone, everyone
    FROM target CROSS JOIN (VALUES ('phase6-0750-first'), ('phase6-0750-second')) AS names(name)
    RETURNING id
)
INSERT INTO zerver_recipient (type_id, type) SELECT id, 2 FROM channels;

UPDATE zerver_stream AS s SET recipient_id = r.id
FROM zerver_recipient AS r WHERE r.type = 2 AND r.type_id = s.id
AND s.name IN ('phase6-0750-first', 'phase6-0750-second');

CREATE TABLE public.phase6_0750_fixture AS
WITH chosen AS (
    SELECT r.id AS realm_id, min(u.id) AS user_id,
        (SELECT min(named.usergroup_ptr_id) FROM zerver_namedusergroup named
         WHERE named.realm_id = r.id AND named.name = 'role:everyone') AS subgroup_id
    FROM zerver_realm r
    JOIN zerver_userprofile u ON u.realm_id = r.id AND NOT u.is_bot
    WHERE EXISTS (SELECT FROM zerver_stream s WHERE s.realm_id = r.id AND s.name = 'phase6-0750-first')
    GROUP BY r.id ORDER BY r.id LIMIT 1
), owned AS (
    INSERT INTO zerver_usergroup (realm_id)
    SELECT realm_id FROM chosen RETURNING id AS group_id, realm_id
)
SELECT chosen.*, owned.group_id,
    ARRAY(SELECT s.id FROM zerver_stream s WHERE s.realm_id = chosen.realm_id
          AND s.name IN ('phase6-0750-first', 'phase6-0750-second') ORDER BY id) AS stream_ids
FROM chosen JOIN owned USING (realm_id);

INSERT INTO zerver_usergroupmembership (user_group_id, user_profile_id)
SELECT group_id, user_id FROM public.phase6_0750_fixture;
INSERT INTO zerver_groupgroupmembership (supergroup_id, subgroup_id)
SELECT group_id, subgroup_id FROM public.phase6_0750_fixture;
UPDATE zerver_stream AS s
SET can_send_message_group_id = f.group_id, can_subscribe_group_id = f.group_id
FROM public.phase6_0750_fixture f WHERE s.id = ANY(f.stream_ids);
UPDATE zerver_userprofile u SET emojiset = 'google-blob'
FROM public.phase6_0750_fixture f WHERE u.id = f.user_id;
UPDATE zerver_realmuserdefault r SET emojiset = 'google-blob'
FROM public.phase6_0750_fixture f WHERE r.realm_id = f.realm_id;

DELETE FROM django_migrations WHERE app = 'zerver'
AND substring(name FROM '^[0-9]{4}') BETWEEN '0751' AND '0756';
COMMIT;
